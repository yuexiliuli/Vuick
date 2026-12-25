//! `CodeEditor` 视图：自研的文本/代码编辑组件（首版）。
//!
//! 渲染：复用 gpui 原生 `ListState`（统一行高、行级虚拟化、内置竖滚动条）+ 外圈
//! `overflow_x_scroll` 横向容器（`h_handle` + gpui-component 滚动条）——
//! 与 markdown 预览同一套成熟模式。行号 gutter 是编辑区左缘的固定叠层
//! （按 ListState 竖向滚动对齐，不随内容横向滚动），每行内容 = `StyledText`
//! （语法着色 + 选区底色）+ 光标竖条。
//!
//! 输入：
//! - 可打印字符/IME 经 [`EntityInputHandler`]（`EditorElement::paint` 里
//!   `window.handle_input`，与 gpui-component 同款挂钩）；
//! - 控制键（方向/Home/End/PageUp/Backspace/Delete/Enter/Tab）+ Ctrl 组合
//!   （C/X/V/A/Z/Y、词移动/删除）全部在 `on_key_down` 按 `Keystroke` 处理，
//!   不依赖 keymap/action 注册，天然拿到 `Modifiers`（Shift 扩展选区），
//!   也不与组件库按键映射打架；
//! - 鼠标：点击定位 / 拖动扩展 / Shift+点击扩展。
//!
//! 撤销：见 [`crate::editor::undo`]；高亮：见 [`crate::editor::highlight`]。
//!
//! 首版取舍：不放行内折行；光标列按等宽字符近似；无多光标；IME 组合各步为独立撤销单元。

// 视口绘制/命中内核逐参数传参 → 放行
#![allow(clippy::too_many_arguments)]

mod input;
mod render;

mod document;
mod edit_delta;
mod editing;
mod interaction;
mod layout;
mod long_hl;
mod rows;
// 模块级 allow（替代已删的 crate 级 `#![allow(dead_code)]`）：`find_goto.rs` 内唯一
// 真死符号 = `test_find_tip_state`（pub(crate)，lib 非测试构建无消费点，仅
// `editor::tests::find` 消费）。该文件是并行评审 agent 在途文件，不逐项改 → dormancy
// 保留（K24），允许项收敛到此模块待文件落定后按需细化。
#[allow(dead_code)]
mod find_goto;

pub(crate) use find_goto::{FIND_TIP_GAP_PX, FindBtn, FindTipState, FindToggle};
// 惰性撤销/重做全文重建（生产 `editing::start_lazy_apply` 调用；探针经 crate 级 re-export
// 复用同一函数做逐字节恒等判别）。
pub(crate) use find_goto::{rebuild_redo_rope, rebuild_undo_rope};

pub(crate) use render::merge_highlights;
// 超长行深横滚快道的前缀宽索引类型（RowData 携带、`build_rows` 建/取，见
// `render::RowCumWidths`；非测试构建有生产消费方，不加 cfg 门控）。
pub(crate) use render::RowCumWidths;
// `char_align_highlights` 仅测试经此路径消费（`editor::tests`），非测试构建会触发
// unused 警告 → 按测试门控（render.rs 内在用法直接引用同模块函数，不受影响）。
#[cfg(test)]
pub(crate) use render::char_align_highlights;
// 字形前进宽持久缓存的测试计数探针（`cfg(test)`；供长行宽度缓存复用/失效断言）。
#[cfg(test)]
pub(crate) use render::{test_advance_cache_stats, test_reset_advance_cache};
// `bracket_guide_color` 单源取色（E3 封口）：生产消费方经 `editing` 同模块/兄弟模块直接
// 调用；仅测试封口经此路径消费 → 按测试门控（防非测试构建 unused 警告）。
#[cfg(test)]
pub(crate) use editing::bracket_guide_color;
#[cfg(test)]
pub(crate) use render::{LONG_LINE_DIRECT_SCAN_BUDGET_BYTES, LONG_LINE_WIDTH_INDEX_MAX_LINE_BYTES};
#[cfg(test)]
pub(crate) use find_goto::{find_replace_button_colors, find_toggle_colors};
#[cfg(test)]
pub(crate) use render::find_card_layout;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    Bounds, FocusHandle, HighlightStyle, Hsla, ListState, Pixels, Point, ScrollHandle,
    SharedString, Window, point, px,
};

use edit_delta::HlDirty;

use crate::editor::buffer::LineKey;
use crate::editor::fold::{BracketChar, BracketPair, Fold, FoldMap};
use crate::editor::highlight::Highlighter;
use crate::editor::markdown::MarkdownDecor;
use crate::editor::undo::UndoManager;
use crate::editor::{Buffer, Selection};

use config::layout::BracketGuidesMode;

/// 代码行高亮回看行数（多行注释/字符串上下文不错位）。
const HL_LOOKBACK_LINES: usize = 16;
/// 语法高亮「分片补色」每帧行数预算（`build_rows` 延后帧：从可见区顶部起本帧只解析
/// 这么些行的真颜色，窗口其余行仍空样式）。**32 行/帧**（恢复滚动即时上色预算：普通
/// 3 屏请求窗可见区 ~40 行可在 1–2 帧内补满；Long/密集行仍由下行字节门约束）。
/// 与其同源 `reanchor_within_budget`（仅解析字节门 64KiB）共同压住单帧尖峰；颜色逐帧
/// 从可见顶往下补，滚动停稳后由 `settle_pending` 在预算内补齐（超预算则延后/分片）。
const HL_FILL_BUDGET_ROWS: usize = 32;
/// 语法高亮「分片补色」每帧**解析字节预算**（64 KiB；与行数预算同时生效，二者任一超限
/// 即停止本帧推进）。只统计可进入 syntect 的 Long/Normal 行字节：Extreme opaque 行不解析、
/// 计 0 字节（可廉价成批推进，不挤占普通行预算）。防「少行 + 巨型 Long 行」按行数放行
/// 把整行/多行同步解析压到一帧。每步至少推进一行（即使单行超预算）避免游标不前进。
const HL_FILL_BUDGET_BYTES: usize = 64 * 1024;
/// 光标条宽（px）。
const CARET_WIDTH_PX: f32 = 2.;
/// 可见行数下限（首帧视口未知时也至少预取这么多）。
const MIN_VISIBLE_ROWS: usize = 12;
/// 横向滚动右缘留白的列数缓冲。
const HSCROLL_MARGIN_COLS: usize = 4;
/// 行号与编辑区左缘（侧边栏侧）之间的留白（px）。
const GUTTER_LEFT_PAD_PX: f32 = 12.;
/// 行号与文本之间的留白（px）。
const GUTTER_RIGHT_PAD_PX: f32 = 6.;
/// 折叠指示箭头的**固定槽宽**（px）。槽恒存在（无箭头时为空但照占位）→ 行号右缘
/// 锚点不随有无箭头而位移，有箭头行不与无箭头行错位；槽内右对齐放「▸/▾」字形。
const FOLD_ARROW_SLOT_PX: f32 = 14.;

/// 编辑器对外事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// 文本被修改（撤销/重做/输入/删除均触发）。
    Edited,
    /// 光标位置 / 选区变化（不修改文本）：鼠标点击、方向键移动、程序化定位（搜索
    /// 跳转 / 侧边栏目录）都发此事件——宿主据此刷新状态栏 `Ln x, Col y` 等派生数据。
    SelectionChanged,
    Focus,
    Blur,
}

/// 不可变行样式段（单行最终样式，含括号字符覆色；跨帧 `Rc` 浅复用）。
type StyleRuns = Rc<Vec<(Range<usize>, HighlightStyle)>>;

/// 空样式段共享单例（占位/空行零分配）。
fn empty_style_runs() -> StyleRuns {
    thread_local! {
        static EMPTY_STYLE_RUNS: StyleRuns = Rc::new(Vec::new());
    }
    EMPTY_STYLE_RUNS.with(|r| r.clone())
}

/// 行样式存储复合键：行身份（文档 id + 行修订戳）+ 基样式修订（syntect 行级修订 /
/// markdown 滤镜 epoch）+ 括号字符覆色修订（仅本行有括号字符时取当前修订，否则 0）
/// + 主题/明暗/语言/重置全局样式修订。
///
/// 语义：任一输入变化才换键 → 未受影响行跨编辑/分片补色/主题无变化帧命中复用；
/// 延迟补色/括号扫描落地/主题切换不会命中旧样式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StyleLineKey {
    line: LineKey,
    base_rev: u64,
    bracket_rev: u64,
    theme_rev: u64,
}

/// 行级不可变样式存储（有界 FIFO）：键命中直接返回 `Rc`（零转换/零括号合并/零克隆）；
/// 未命中才把该行 runs 转成 `HighlightStyle` 并按需做括号覆色合并一次。
#[derive(Default)]
struct StyleLineStore {
    entries: HashMap<StyleLineKey, StyleRuns>,
    order: VecDeque<StyleLineKey>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    conversions: usize,
    #[cfg(test)]
    bracket_merges: usize,
}

impl StyleLineStore {
    const CAP: usize = 2048;

    fn get(&mut self, key: StyleLineKey) -> Option<StyleRuns> {
        if let Some(runs) = self.entries.get(&key) {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            Some(runs.clone())
        } else {
            None
        }
    }

    fn get_or_build(
        &mut self,
        key: StyleLineKey,
        chars: &[BracketChar],
        palette: &[Hsla; 3],
        convert_base: impl FnOnce() -> Vec<(Range<usize>, HighlightStyle)>,
    ) -> StyleRuns {
        if let Some(runs) = self.get(key) {
            return runs;
        }
        #[cfg(test)]
        {
            self.conversions += 1;
        }
        let base = convert_base();
        let final_runs = if chars.is_empty() {
            base
        } else {
            #[cfg(test)]
            {
                self.bracket_merges += 1;
            }
            render::merge_color_overrides(&base, chars, palette)
        };
        let runs = Rc::new(final_runs);
        self.insert(key, runs.clone());
        runs
    }

    fn insert(&mut self, key: StyleLineKey, runs: StyleRuns) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key);
        }
        self.entries.insert(key, runs);
        while self.entries.len() > Self::CAP
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize, usize) {
        (self.hits, self.conversions, self.bracket_merges)
    }
}

/// Sticky 钉头行样式缓存键：行身份 + 上下文/样式修订。
///
/// - `line`：`LineKey`（文档 id + 行内容修订戳）——编辑该行 / 换文档即失配；
/// - `base_rev`：语法模式的跨行解析上下文修订 = `buffer.version()`（任意编辑都可能
///   改变块注释/多行字符串状态）；markdown 模式为 0（上下文由 `md_rev` 承担）；
/// - `md_rev`：markdown 模式的围栏上下文修订 = `buffer.version()`（不采用
///   `md_decor.style_epoch()`：后者在每次窗口重扫/滚动时推进，会把钉头缓存打成
///   每帧 miss —— 稳定滚动帧必须命中）；
/// - `bracket_rev`：本行括号字符覆色修订（无括号行=0，括号表变化不无效化无括号行）；
/// - `theme_rev`：`global_style_rev`（主题/明暗/语言/整篇重置）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StickyHlKey {
    line: LineKey,
    base_rev: u64,
    md_rev: u64,
    bracket_rev: u64,
    theme_rev: u64,
}

/// Sticky 钉头最终样式缓存（有界 FIFO）：存**已合并/已括号覆色**的不可变 `Rc` 样式段。
///
/// 目的：稳定滚动帧的钉头祖先行直接命中（零主高亮器/md 缓存改动、零重解析、零
/// `StyleLineStore` 转换/括号合并 churn）。未命中才用**隔离的临时 Highlighter /
/// 临时 MarkdownDecor** 按有界回看计算，绝不碰可见窗口共用的主高亮器/md 滤镜缓存。
#[derive(Default)]
struct StickyHlCache {
    entries: HashMap<StickyHlKey, StyleRuns>,
    order: VecDeque<StickyHlKey>,
    #[cfg(test)]
    hits: usize,
    #[cfg(test)]
    misses: usize,
}

impl StickyHlCache {
    /// 链长上限 ≤20；留出滚动/编辑换代余量，有界防常驻增长。
    const CAP: usize = 64;

    fn get(&mut self, key: StickyHlKey) -> Option<StyleRuns> {
        if let Some(runs) = self.entries.get(&key) {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            Some(runs.clone())
        } else {
            None
        }
    }

    fn put(&mut self, key: StickyHlKey, runs: StyleRuns) {
        #[cfg(test)]
        {
            self.misses += 1;
        }
        if !self.entries.contains_key(&key) {
            self.order.push_back(key);
        }
        self.entries.insert(key, runs);
        while self.entries.len() > Self::CAP
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize, usize) {
        (self.hits, self.misses, self.entries.len())
    }
}

/// 逻辑行 `logical` 的括号字符在括号字符表（按 `(line, col)` 升序）中的下标段
/// `[start, end)`；无 → 空 range。
fn bracket_chars_range(chars: &[BracketChar], logical: usize) -> Range<usize> {
    let start = chars.partition_point(|c| c.line < logical);
    let end = chars.partition_point(|c| c.line <= logical);
    start..end
}

/// 有括号字符的行按当前括号修订键控；无括号行覆色为恒等，键用 0 使括号表变化不
/// 无效化无括号行（未受影响行复用）。
fn effective_bracket_rev(chars: &[BracketChar], bracket_rev: u64) -> u64 {
    if chars.is_empty() { 0 } else { bracket_rev }
}

/// 一行已解析样式（键 + 不可变样式段）。
#[derive(Clone)]
struct LineStyle {
    key: StyleLineKey,
    runs: StyleRuns,
}

/// 本帧高亮窗口结果：对齐 `[lo_l, hi_l]` 的逻辑行样式；`None` = 占位空样式
/// （延迟补色尚未覆盖/首帧零解析），不得写入最终缓存。
struct StyleWindow {
    lo_l: usize,
    lines: Vec<Option<LineStyle>>,
}

impl StyleWindow {
    fn new(lo_l: usize, hi_l: usize) -> Self {
        let len = hi_l.saturating_sub(lo_l).saturating_add(1);
        let mut lines = Vec::with_capacity(len);
        lines.resize_with(len, || None);
        Self { lo_l, lines }
    }

    fn get(&self, logical: usize) -> Option<&LineStyle> {
        logical
            .checked_sub(self.lo_l)
            .and_then(|i| self.lines.get(i))
            .and_then(|o| o.as_ref())
    }

    fn runs(&self, logical: usize) -> &[(Range<usize>, HighlightStyle)] {
        self.get(logical)
            .map(|ls| ls.runs.as_slice())
            .unwrap_or(&[])
    }
}

/// 行静态内容层（跨帧缓存，不可变）：buffer 文本 + 行样式（不可变 `Rc` 共享）+ 无选区
/// 合并结果。滚动帧命中直接 `Rc` 浅复用，零分配零合并。
#[derive(Clone)]
struct RowContent {
    /// 渲染窗口内的文本（`buffer.line_text(row)` 一次性物化，跨帧共享）。
    text: SharedString,
    /// 行内最终样式段（含括号字符覆色；不可变 `Rc`，与 [`StyleLineStore`] 共享）。
    /// 也是选区活动时动态重合并的输入（见 [`RowData::highlight_override`]）。
    hl_styles: StyleRuns,
    /// 无选区合并结果（= `merge_highlights(hl_styles, None, _)`，按当前代码合并语义
    /// 定格）：选区坍缩时直接复用，跳过每行 O(段²) 的合并与分配。
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

impl RowContent {
    /// 物化一行内容：文本 + 样式定格。选区坍缩帧可直接复用 `highlights`。
    fn materialize(buffer: &Buffer, row: usize, hl_styles: StyleRuns) -> Self {
        let text = buffer.line_text(row);
        // 无选区合并不使用 sel_bg（见 merge_highlights：仅选区覆盖段才上底色）；
        // 静态内容层不含同词高亮（那是动态层，见 row_highlight_override）。
        let highlights = merge_highlights(&hl_styles, None, Hsla::default(), &[]);
        Self {
            text,
            hl_styles,
            highlights,
        }
    }

    fn empty() -> Self {
        Self {
            text: SharedString::new_static(""),
            hl_styles: empty_style_runs(),
            highlights: Vec::new(),
        }
    }
}

/// 行渲染数据（`list` 闭包只读）。
#[derive(Clone)]
struct RowData {
    /// 静态内容层（`Rc` 浅复用：无编辑滚动帧直接引用缓存条目，不重新物化）。
    content: Rc<RowContent>,
    /// 选区活动帧的动态合并结果（= `merge_highlights(hl_styles, Some(sel), bg)`）。
    /// `None` = 选区坍缩：直接读 `content.highlights`（滚动帧零分配零合并）。
    highlight_override: Option<Vec<(Range<usize>, HighlightStyle)>>,
    /// 本行是否绘制光标 + 光标 x（相对文本起点，px）。按帧状态现算，不入缓存。
    caret: Option<f32>,
    /// 本行是折叠首行时折叠指示「…」的 x（相对文本起点，px）。折叠状态按帧现算，
    /// 不入缓存。`None` 非折叠首行。独立元素渲染（不进 `StyledText`/shape_text），
    /// 不污染行内测量。
    folded: Option<f32>,
    /// 本行是否为「光标所在行」（持焦且 selection head 落本行范围内）。按帧现算、
    /// 不入缓存，与 `caret`/`folded` 同级——但不受光标闪烁影响（head 位置稳定即
    /// 恒高亮）。折叠优先于本高亮（见 `row_element` 的互斥 `when`）。
    active: bool,
    /// 超长行深横滚快道的「每字符前缀真实宽」索引（`render::RowCumWidths`，仅超长行
    /// 且已横滚时 `build_rows` 建/取，`Rc` 浅复用跨帧共享）。`None` = 短行/未建 →
    /// `styled_row_text` 回落逐字扫描（语义不变）。
    widths: Option<Rc<RowCumWidths>>,
}

impl RowData {
    /// 渲染消费的样式段：选区坍缩用缓存的无选区合并结果；选区活动用逐帧动态合并。
    fn highlights(&self) -> &[(Range<usize>, HighlightStyle)] {
        match &self.highlight_override {
            Some(v) => v,
            None => &self.content.highlights,
        }
    }

    fn empty() -> Self {
        // 空行兜底：共享同一份零分配的内容层（thread_local 单例），避免窗口外每个
        // 空行都新建两个空 Vec。
        thread_local! {
            static EMPTY_CONTENT: Rc<RowContent> = Rc::new(RowContent::empty());
        }
        let content = EMPTY_CONTENT.with(|c| c.clone());
        Self {
            content,
            highlight_override: None,
            caret: None,
            folded: None,
            active: false,
            widths: None,
        }
    }
}

/// 单击/双击同词高亮的**模式**，决定坍缩分支取得哪一对主题 token 作 focus/peer 色。
/// **非空选区分支不随 mode**（2026-12-08 用户三连决策：统一三档模型——0 档整词基础
/// `click_peer_bg`、1 档其它词选中片段 `click_bg`、2 档锚词选中片段选区色）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WordHlMode {
    /// 单击：坍缩分支聚焦 `#253a42`、其它 `#182d36`。
    Single,
    /// 双击：坍缩分支聚焦 `#255f78`、其它 `#1e4352`。word 层恒渲染且**不盖过选区底**
    /// （2026-12-08 用户多轮决策）；三档模型统一后已不再按 mode 区分颜色——enum/token
    /// 保留（休眠引用），选中片段时以统一一套上色。
    Double,
}

/// 同词高亮的**钉**：只在 `on_mouse_down` 重算（单击设 / 双击设 Double / 三击与点空白
/// 清除；`on_mouse_move` 拖选与键盘移动**不改** pin —— 定格到下次点击）。
///
/// 改型（2026-12-07 用户性能裁定）：**无全文扫描**。`word` = 钉住词的文本快照（同词判定
/// 依据，钉期间不随编辑变化）；渲染期对每个可见逻辑行现扫该词的整词 run（O(可见字节)/帧、
/// 与文档规模无关）。`line_matches` = 行级即时扫的 **memo**：键 `LineKey`（文档 id + 行
/// 修订戳，替代旧 `(buffer.version, 逻辑行)`），**跨帧保留**（同 pin 重叠可见行直接命中，
/// 不再每帧重扫；容量封顶 `WORD_HL_MEMO_CAP` 防滚动无限累积）——pin 换词 = `set_word_hl`
/// 换全新 pin（memo 随新 pin 清零），单击空白/三击/整篇换文档 = `self.word_hl = None`
/// 丢弃整枚 pin；编辑只使受影响行戳变新（未受影响行 memo 保留命中，不再整表清空）。
/// 操作 O(1)、无扫描。
struct WordHlPin {
    mode: WordHlMode,
    /// 被点击/双击的「聚焦词」绝对字节范围（渲染时只对**可见**逻辑行内的命中做聚焦标记：
    /// 聚焦行滚出视野时可见区只显 peer 色，滚回即恢复聚焦色——每帧现算，天然正确）。
    focus: Range<usize>,
    /// 钉住词的文本快照（= `focus` 对应文本；同词判定的「词」定义，CJK/下划线同
    /// `movement::is_word_char`）。
    word: Arc<str>,
    /// 行级即时扫 memo：`LineKey → 该行该词的全部整词 run`（行内相对字节、升序、含
    /// focus 命中）。跨帧复用；编辑仅使受影响行键失配、pin 换词/清除随整枚 pin 换代。
    line_matches: HashMap<LineKey, Rc<Vec<Range<usize>>>>,
}

/// 行级静态内容缓存：键 = `LineKey`（文档 id + 行修订戳，替代旧 `(buffer.version(), 逻辑行)`）。
///
/// 目标：滚动帧把「整窗重物化（每行一次 String 分配 + 一次 O(段²) 样式合并）」降为
/// 「只物化新进窗口的行」——命中行 `Rc` 浅复用，零分配零合并。
///
/// 结构与选型理由：
/// - 键用**逻辑行**而非视觉行：文本与高亮本就按逻辑行解析；视觉行随折叠状态可变，
///   若按视觉行键会在折叠变化时让未改行整窗失效抖动。
/// - `HashMap` + 有界 FIFO 淘汰（`CAP` ≈ 十余个窗口高，与滚动访问近似单调匹配）：
///   滚动只换窗，增删查 O(1)；有界封顶防大文档一路滚动把缓存涨到 O(全文)。
/// - 有效性 = 键命中 **且** 缓存 raw runs 与本帧新鲜解析逐位相等（[`Self::probe`]）：
///   syntect/md 的重锚（滚动上移出缓存、大缺口下跳、回看上下文变化）会让同一
///   `LineKey` 产出不同 runs——逐位比对把这些行自动打回重物化并覆写，
///   保证「任意编辑 + 滚动序列下渲染结果与每帧全建逐位一致」。
///
/// 失效语义：
/// - 编辑 / 撤销 / 重做：受影响行 `LineStamp` 换新代际 → 仅该行键失配；未受影响行
///   （含行号平移的 suffix）键不变 → 继续命中复用（有界淘汰回收旧键）。
/// - 整篇替换（`reset_document`）：显式 `clear()`；且 `LineKey.doc_id` 随新 Buffer id
///   变化，即使未清也不会命中上一份文档。
/// - 折叠变化：不失效（内容与折叠无关；折叠指示是动态层，不在缓存里）。
/// - 字号 / 主题变化：不失效（内容 = 字节区间 + 样式，与字形/底色无关）。
#[derive(Default)]
struct RowCache {
    /// 键 = 行键 + 样式修订（[`StyleLineKey`]）命中 → 浅复用；未命中 → 重物化并覆写。
    /// 不再逐位比较样式段向量（样式修订由 [`StyleLineStore`] 保证内容一致，O(1) 查键）。
    entries: HashMap<StyleLineKey, Rc<RowContent>>,
    /// FIFO 淘汰序（仅最旧回收；滚动访问近似单调，无需 LRU 晋升）。
    order: VecDeque<StyleLineKey>,
    /// 命中计数（测试探针：滚动帧复用证明）。
    hits: usize,
    /// 测试探针：RowCache 对样式段做整向量比较的次数（改键控修订后应恒 0）。
    #[cfg(test)]
    vector_compares: usize,
}

impl RowCache {
    const CAP: usize = 1024;

    /// 命中判定：行键 + 样式修订键命中即可复用（样式内容缓存由 [`StyleLineStore`]
    /// 同键保证；不比较完整样式向量）。
    fn probe(&mut self, key: StyleLineKey) -> Option<Rc<RowContent>> {
        match self.entries.get(&key) {
            Some(c) => {
                self.hits += 1;
                Some(c.clone())
            }
            None => None,
        }
    }

    fn put(&mut self, key: StyleLineKey, content: Rc<RowContent>) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key);
        }
        self.entries.insert(key, content);
        while self.entries.len() > Self::CAP
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.hits = 0;
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        (self.hits, self.entries.len())
    }

    #[cfg(test)]
    fn vector_compares(&self) -> usize {
        self.vector_compares
    }
}

/// 超长行「每字符前缀真实宽」索引缓存（深横滚窗口化的宽度来源，见
/// `render::RowCumWidths`）。键 = `LineKey`（文档 id + 行修订戳，替代旧 `(version,row)`），
/// 失效与 [`RowCache`] 同源：编辑仅失效受影响行（未编辑 Long/Extreme 行宽索引跨编辑
/// 复用） / 整篇替换显式 clear 且 doc_id 变化；**字体/字号变化**（`refresh_metrics`
/// 指纹变）由显式 clear 作废（宽度与字形挂钩，与 `RowCache` 的「内容字形无关」语义
/// 正交，故二者独立缓存、不共享失效）。
///
/// 值 = 该行前缀宽索引（`Rc` 浅复用）；仅在「横滚中 + 超过
/// [`render::LONG_LINE_HVIEW_MIN_CHARS`]」时建/取（短行/停行首零构建）。有界 FIFO
/// 封顶防大文档一路横滚把缓存涨到 O(全文)（同 [`RowCache::CAP`] 的访问近似单调）。
#[derive(Default)]
struct RowWidthCache {
    /// 内部可变：`row_x_for_byte`/`row_closest_index_for_x`/`offset_at_point` 等只读
    /// 几何查询（`&self`）按需写入惰性索引，避免为缓存把整条命中/输入 API 改成
    /// `&mut self` 引发大面积签名churn（单线程 UI 状态，RefCell 借用仅覆盖
    /// HashMap 读写、不跨 `window.text_system()`/整形调用）。
    inner: RefCell<RowWidthCacheInner>,
}

#[derive(Default)]
struct RowWidthCacheInner {
    entries: HashMap<LineKey, Rc<RowCumWidths>>,
    order: VecDeque<LineKey>,
    /// 当前缓存条目累计堆字节（`RowCumWidths::heap_bytes` 之和）：全局字节预算淘汰用。
    total_bytes: usize,
    /// 测试探针：实际建索引次数（验证 byte_col==0 快路径/命中不建索引）。
    #[cfg(test)]
    builds: usize,
}

impl RowWidthCache {
    // 每索引约 8B/字符（f32 前缀宽 + u32 字节偏移）；超长行单索引可达数百 KB~数 MB。
    // CAP 设小 + FIFO 最旧淘汰：防大文档一路横滚把缓存涨到 O(全文)级内存。
    const CAP: usize = 64;
    /// 全局缓存字节预算（64 MiB）：条目数未到 CAP 时仍按累计堆字节 FIFO 淘汰，
    /// 防多条接近行长度上限的索引叠加出数百 MB 常驻内存。
    const BYTE_BUDGET: usize = 64 * 1024 * 1024;

    fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.entries.clear();
        inner.order.clear();
        inner.total_bytes = 0;
    }

    fn get(&self, key: LineKey) -> Option<Rc<RowCumWidths>> {
        self.inner.borrow().entries.get(&key).cloned()
    }

    fn insert(&self, key: LineKey, value: Rc<RowCumWidths>) {
        let mut inner = self.inner.borrow_mut();
        let bytes = value.heap_bytes();
        if !inner.entries.contains_key(&key) {
            inner.order.push_back(key);
        } else if let Some(old) = inner.entries.get(&key) {
            inner.total_bytes = inner.total_bytes.saturating_sub(old.heap_bytes());
        }
        inner.entries.insert(key, value);
        inner.total_bytes = inner.total_bytes.saturating_add(bytes);
        #[cfg(test)]
        {
            inner.builds += 1;
        }
        while (inner.entries.len() > Self::CAP || inner.total_bytes > Self::BYTE_BUDGET)
            && let Some(old_key) = inner.order.pop_front()
        {
            if let Some(old) = inner.entries.remove(&old_key) {
                inner.total_bytes = inner.total_bytes.saturating_sub(old.heap_bytes());
            }
        }
    }

    /// 取或建某逻辑行的前缀宽索引。直接消费 `buffer.text().slice_line(row)` 的
    /// `RopeSlice`（零拷贝、不物化整行 `String`），宽度口径与 `long_line_window` 的
    /// `layout_width` + 同字备忘逐位一致。短行 / 空行 / 全零宽行 / 超 4GiB 行 /
    /// **行长超过 [`render::LONG_LINE_WIDTH_INDEX_MAX_LINE_BYTES`]** → `None`（不建、
    /// 不分配）。首次为某 LineKey 建 = O(字符数) 一次（摊销），此后 O(1) Rc 命中。
    fn get_or_build_line(
        &self,
        key: LineKey,
        line: ropey::RopeSlice<'_>,
        window: &mut Window,
        mono: &SharedString,
        font_size: Pixels,
    ) -> Option<Rc<RowCumWidths>> {
        if let Some(v) = self.get(key) {
            return Some(v);
        }
        // 行长上限门：在建索引/分配前早退（超大单行不得物化每字符稠密索引）。
        if line.len() > render::LONG_LINE_WIDTH_INDEX_MAX_LINE_BYTES {
            return None;
        }
        if line.len() <= render::LONG_LINE_HVIEW_MIN_CHARS {
            return None;
        }
        let built = render::build_row_cum_widths_real_slice(line, mono, font_size, window)?;
        if built.cum.len() <= 1 {
            return None; // 空 / 全零宽行无需索引
        }
        // 同键可能被并发前一次查询抢先插入：以已存在者为准。
        if let Some(v) = self.get(key) {
            return Some(v);
        }
        let v = Rc::new(built);
        self.insert(key, v.clone());
        Some(v)
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize) {
        let inner = self.inner.borrow();
        (inner.builds, inner.entries.len())
    }

    /// 测试探针：当前缓存条目累计堆字节数（全局预算淘汰观测）。
    #[cfg(test)]
    fn cached_bytes(&self) -> usize {
        self.inner.borrow().total_bytes
    }
}

/// A1 WordWrap：单逻辑行断行结果缓存（键 = `(LineKey, 断行宽 px)`）。
///
/// 目标（R6 滚动零重排）：`build_rows` 每帧按「段」物化时，同一逻辑行同一断行宽下
/// 的 gpui `WrappedLine` ℞ 浅复用——滚动只换窗，命中行零重 shape、零分配。
///
/// 结构与选型理由（仿 [`RowCache`]）：
/// - 键含**断行宽**（`f32::to_bits()` 精确相等）：宽是 wrap 几何的事实源之一，
///   换宽（视口 resize / 字体变）即失效；不用近似键，避免「≈ 同宽却复用错几何」。
/// - `HashMap` + 有界 FIFO 淘汰（`CAP` 同 [`RowCache`]，滚动访问近似单调）。
/// - 编辑仅使受影响行 `LineKey` 失配（未受影响行断行结果跨编辑复用）；整篇替换由
///   [`Self::clear`] 显式兜底且 `doc_id` 变化（防命中上一份，同 `RowCache`）。
/// - wrap 开关（`set_soft_wrap`）显式 [`Self::clear`]（宽未变、只是档变 → 旧断行
///   结果不再可信）。
#[derive(Default)]
struct WrapCache {
    entries: HashMap<(LineKey, u32), Rc<gpui::WrappedLine>>,
    order: VecDeque<(LineKey, u32)>,
}

impl WrapCache {
    const CAP: usize = 512;

    fn get(&self, key: (LineKey, u32)) -> Option<Rc<gpui::WrappedLine>> {
        self.entries.get(&key).cloned()
    }

    fn put(&mut self, key: (LineKey, u32), wl: Rc<gpui::WrappedLine>) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key);
        }
        self.entries.insert(key, wl);
        while self.entries.len() > Self::CAP
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

/// `list` 闭包捕获的只读渲染上下文。
struct RowView {
    lo: usize,
    rows: Vec<RowData>,
    line_height: Pixels,
    mono: SharedString,
    font_size: Pixels,
    caret_color: Hsla,
    /// 折叠指示器/「…」等次要文字色。
    fold_color: Hsla,
    /// 已折叠行整行底色（比选区淡，见 `refresh_metrics`）。
    fold_bg: Hsla,
    /// 光标所在行（持焦且 head 落行内）整行高亮底（=`colors.editor_active_line_bg`，
    /// 与折叠行同色，见 `refresh_metrics`）。
    active_line_bg: Hsla,
    /// 当前横向滚动像素（内容被推向左的量，见 [`CodeEditor::hscroll_px`]）——
    /// 超长行「横向窗口化」按它裁剪行文本（宽度限于可视窗 ± 余量，见
    /// `render::styled_row_text`）。渲染期快照，不入行缓存。
    hscroll_px: f32,
    /// 文本区可视宽（px，= `compute_content_width` 的 `harea_w`）——窗口化右缘依据。
    harea_w: f32,
    /// 等宽格宽（px）——窗口化余量 px 换算用（`char_width_units` 同一格宽口径）。
    char_width: f32,
}

/// 固定窗口虚拟化：ListState **不再持有全文 N 条目的 O(N) 树**（126MB / 3.2M 行/// 白占 ~300MB）。改为 ListState 恒持 [`LIST_WINDOW_ROWS`] 条「窗口」，滚动位置由
/// [`CodeEditor::window_base`]（窗口首行绝对行号）+ ListState 相对滚动合成：
/// - 目标超出当前窗口即 `reset(WINDOW)` 重定位（O(窗口)，一刀切重定位、无需分帧）；
/// - 量程/clamp 全部按**全文** `scroll_item_count()×行高` 算（与窗口无关）；
/// - 打开大文件瞬时 O(1)：不再需要「两段式 + 分帧增长」机制。
///
/// 条目高度仍全部按需实测（不预铺 uniform），纵向量程由像素级确定性滚动条承担。
///
/// 固定窗口条目数：需 ≥ 最高分辨率的可见行 + 过扫余量（512 × 行高 ≈ 上万 px 视口）。
const LIST_WINDOW_ROWS: usize = config::limits::EDITOR_LIST_PROVISIONAL_ROWS;

/// 测试探针（`cfg(test)`）：整篇 `set_text`/`set_rope_with_stats`（reset_document 级联）
/// 被调次数。app 层「WYSIWYG 写回走增量路径」回归断言：切回**编辑过的大文档**不得再
/// 走整篇 set_text（旧实现 debug ~11s；增量 `apply_replaces` 不计数）。
#[cfg(test)]
pub(crate) static CODE_EDITOR_FULL_RESET_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 语法高亮「分片补色」进度（`build_rows` 的延后帧用它逐帧从可见区顶部往下补色）。
///
/// 背景：大 `.rs` 拖滚动条/远跳时，`Highlighter::accept_deferred` 把窗口登记为
/// `pending`（本帧延后满窗空样式）。改进 = 延后帧不再全空：本帧只从**可见区顶部**
/// 逻辑行起按 `HL_FILL_BUDGET_ROWS` 行/`HL_FILL_BUDGET_BYTES` 字节双预算解析真颜色
/// （其余行空样式），相邻帧窗口一致 → 游标继续下推，直到 `settle`（滚动停稳）一次有界
/// 重锚补齐整窗、清 pending。这样
/// 「滚动中可见区顶部一段始终有色、停稳后首批颜色几十 ms 出现」，告别全程死白。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HlFill {
    /// 本补色会话所属请求窗口 `(lo_l, hi_l)`（**逻辑行**）；与前帧窗口不一致（仍在
    /// 拖）/编辑器版本变了（编辑）→ 重锚回新窗口可见顶。
    window: (usize, usize),
    /// 会话建立时的 `buffer.version`；编辑后重锚从头补（下方缓存已随编辑失效）。
    version: u64,
    /// 会话可见区顶部逻辑行（= 补色起点，`vis_top` 非窗口 `lo`——窗口 `lo` 含上方过扫，
    /// 先给不可见行上色没用）。
    vis_top_l: usize,
    /// 下一个待补逻辑行（向下阶段：`vis_top_l → hi_l`）。`> hi_l` 表示可见区顶到窗口底
    /// 已补完，剩余「上方过扫 `[lo_l, vis_top_l)`」由 settle 一次补齐。
    cursor: usize,
    /// P6：本补色会话的「首帧零解析」是否已消费（打开首帧高亮缓存为空时，本帧
    /// **不解析任何 syntect**，直接渲染纯文本让「文件开头」即刻可见；第二帧起每帧
    /// 32 行补色）。窗口/版本变化重置会话时自动归 false。
    first_pass_done: bool,
}

impl HlFill {
    /// 分片补色会话是否仍在「该窗口 + 版本」的进行中（下一待补行 ≤ 窗口底）。
    /// `build_rows` 用它门控：补色期间不回落同步整窗解析、也不 `settle` 整窗重锚——
    /// 两者都会在补色早期一次性同步解析整窗（debug 数百 ms），把「打开大 .rs 首帧先出
    /// 纯文本」打回「一帧冻结空白」（P5 根因）。
    fn active(&self, version: u64, lo_l: usize, hi_l: usize) -> bool {
        self.version == version && self.window == (lo_l, hi_l) && self.cursor <= hi_l
    }
}

/// 自研代码编辑器（首版）。
pub struct CodeEditor {
    buffer: Buffer,
    selection: Selection,
    undo: UndoManager,
    focus_handle: FocusHandle,
    /// 文本区 ListState（竖向虚拟化 + 滚动 + 竖滚动条量程）。行号列**不是**独立的
    /// O(N) ListState（大文档会白存 3.2M 个空行条目 ≈ 300MB），而是同一帧用本列表
    /// 的 `logical_scroll_top` 反推出可见行号、以叠层绝对定位渲染（见 render gutter）——
    /// 与 List 行绘制共用同一滚动状态、同一帧，天然逐像素锁步。
    list_state: ListState,
    h_handle: ScrollHandle,
    highlighter: Highlighter,
    /// 背景 Long 行高亮（隔离 Highlighter 后台整窗解析 → 落地行级只读样式，
    /// 见 [`long_hl::LongHlState`]）。
    long_hl: long_hl::LongHlState,
    /// 最近一次编辑对高亮的影响范围（`(min_row, tail_new, delta)`，见
    /// [`Highlighter::set_dirty`]）：由 `apply_edit_synced` 写、`build_rows` 取走喂给
    /// `Highlighter` 做「局部重解析 + 收敛早退」，避免逐键把整窗重跑 syntect。
    /// 整篇替换/打开/整树与惰性替换置 `None`（走整段重解析）；单 edit 的撤销/重做由
    /// 调用方在 `resync_list` 之后重新登记保守增量边界。
    hl_dirty: Option<HlDirty>,
    /// 语法高亮「分片补色」进度（延后帧逐帧下刷，见 [`HlFill`]；滚动停稳 settle 后
    /// 复位为默认）。
    hl_fill: HlFill,
    /// 顶部过扫缺口待补登记 `(lo_l, hi_l, buffer_version)`：上滚小步时可见行已覆盖、
    /// 仅顶部过扫未入缓存（`VisibleAccept::Partial`）→ 本帧部分渲染（缺口 None 占位），
    /// 下一帧同窗口/同版本由 `fill_top_overscan_bounded` 在有界预算内补齐。窗口/版本
    /// 变化即作废（避免对旧窗口补写）。
    hl_top_fill_pending: Option<(usize, usize, u64)>,
    /// 顶部过扫补齐「预算拒绝 no-retry」登记 `(lo_l, hi_l, buffer_version)`：同窗口/
    /// 同版本不再尝试解析也不再预约 RAF（防空转）；窗口/版本变化自动清除并允许重试。
    hl_top_fill_denied: Option<(usize, usize, u64)>,
    /// Sticky 钉头 miss 时的只读复用统计 `(主缓存命中, 快照命中, 临时解析兜底)`：
    /// 仅 miss 路径自增（热路径零开销）；`WY_TRACE` 开启时同步输出一行诊断。
    sticky_reuse_stats: (u64, u64, u64),
    /// 行级不可变样式存储：按 `LineKey` + 样式修订复用每行最终样式段（含括号覆色），
    /// 稳定帧零转换/零括号合并/零克隆；有界 FIFO。见 [`StyleLineStore`]。
    style_store: StyleLineStore,
    /// Sticky 钉头行最终样式缓存（独立于主高亮器/md 缓存与 `style_store`）：
    /// 稳定滚动帧命中零解析/零转换/md 缓存零改动。见 [`StickyHlCache`]。
    sticky_hl_cache: StickyHlCache,
    /// 主题/明暗/语言/整篇重置等全局样式输入修订号（并入 [`StyleLineKey`]）。
    global_style_rev: u64,
    /// 括号字符覆色层修订号：括号字符表落地/清空、调色板变化时推进（并入键）。
    bracket_style_rev: u64,
    /// M5-B2-3 行级缓存：`build_rows` 按 `StyleLineKey` 复用行静态内容（文本 + 合并后
    /// 样式）。滚动帧只物化新进窗口的行；编辑/撤销/重做仅失效受影响行，整篇替换由
    /// [`Self::reset_document`] 显式清空。见 [`RowCache`]。
    row_cache: RowCache,
    /// 超长行「每字符前缀真实宽」索引缓存（深横滚窗口化快道的宽度来源，见
    /// [`RowWidthCache`]）；字体/字号变化与整篇替换显式清空。
    row_width_cache: RowWidthCache,
    /// A1 WordWrap 开关（`set_soft_wrap` 设置；`false` = 既有「1 逻辑行 = 1 可视行」
    /// 路径，段表 1:1，本批全部既有测试即基线）。
    wrap: bool,
    /// 概览标尺（find 命中轨道标记）运行时开关。默认种子 `config::layout::OVERVIEW_RULER`；
    /// 宿主面板渲染期逐帧推送模型值。无需失效——`overview_markers`/`ruler_markers` 每
    /// 渲染帧从 find 状态现算，无按开关缓存的键。
    overview_ruler: bool,
    /// 编辑区代码标题吸顶（Sticky Scroll）运行时开关。默认种子 `config::layout::STICKY_SCROLL`；
    /// 宿主面板渲染期逐帧推送模型值。无需失效——`compute_sticky_chain` 每渲染帧现算
    /// （空链即钉头消失/滚动量程归位），无按开关缓存的键。
    sticky_scroll: bool,
    /// A1 WordWrap 段索引（折叠后可视行 → wrap 断行段数前缀表；见 `wrap::WrapIndex`）。
    wrap_index: crate::editor::wrap::WrapIndex,
    /// 渲染期断行宽（px，= 文本区可视宽 `harea_w`；`sync_wrap_width` 每帧写入，
    /// 变化 → 段表/断行缓存失效）。wrap=false 时恒 0（不被消费）。
    wrap_width_px: f32,
    /// A1 WordWrap 横向量程联动（C10）：上一帧 `build_rows_wrapped` 物化窗口内
    /// **最宽断段**（px）。全部断段 ≤ wrap_w → 0（content_w=harea，横滚 0）；
    /// 超 wrap_w 的不可断 token 段 → 保留长行横滚**窗口化**兜底（内容宽=最宽段）。
    /// wrap=false 恒 0（不被消费）。
    wrap_overflow_px: f32,
    /// P4/D8：大档段表「后台摊平分批收敛」每帧行预算（`converge_wrap_segments` 每帧
    /// 至少校正这些（折叠后）可视行段数到精确真值，下帧续；默认 256 → 30k 行约
    /// 117 帧 ≈ 2s（@60fps）收敛，单帧增量（shape+段表尾部平移）≪ 10ms 卡顿线
    /// （见 `wrap.rs` 探针 + `a1_wrap_p4_large_doc_converge_no_stall`）。测试可调大
    /// 加快收敛断言、置 0 禁用。
    wrap_converge_budget: usize,
    /// 测试用：P4/ISSUE#3 —— `wrap_sync_after_rows` 实际执行体次数（wrap=false 门控
    /// 守卫后恒 0；判别「false 编辑路径不调 wrap 同步」的探针）。
    #[cfg(test)]
    wrap_sync_calls: usize,
    /// 测试用：wrap 路径实际向 `TextSystem::shape_text` 发起断行整形的次数
    /// （Extreme 单行横向策略应恒不增：`wrap_row_layout`/`row_wrap_layout_ref`
    /// 在调用 shape 前按 `LinePolicy::wrap_single_row` 短路）。
    #[cfg(test)]
    wrap_shape_requests: Cell<usize>,
    /// A1 WordWrap 断行缓存：`(LineKey, 断行宽 px)` → `Rc<WrappedLine>`
    /// （仿 [`RowCache`]：滚动帧命中 `Rc` 浅复用、零重 shape；见 [`WrapCache`]）。
    wrap_cache: WrapCache,
    /// Markdown「所见即所得」滤镜：.md 时替代 syntect 行高亮，把记号画淡、正文
    /// 应用加粗/斜体/代码/链接/标题等富样式（只改样式，文本/光标/选区不变）。
    md_decor: MarkdownDecor,
    /// 是否为 Markdown 文档（true 时行渲染走滤镜扫描而非 syntect）。
    md_mode: bool,
    language: Option<String>,

    // —— 字体度量（render 时由主题解析）——
    mono: SharedString,
    font_size: Pixels,
    line_height: Pixels,
    char_width: Pixels,
    metrics_ready: bool,
    /// 上一次字体度量重算时的依赖指纹 `(等宽字体族, 字号)`：`resolve_font` +
    /// `ch_advance` 的唯一输入是二者，指纹未变即跳过昂贵重算。`None` = 尚未首算。
    metric_fp: Option<(SharedString, Pixels)>,
    /// 字体度量全量重算次数（含首帧）；测试断言「同主题连续帧不再重算」的可观察信号。
    metric_compute_count: usize,

    // —— 布局状态 ——
    row_count: usize,
    hscroll_cols: usize,
    visible_chars: usize,
    gutter_chars: usize,
    gutter_width_px: Pixels,
    /// 横向内容宽（px，Buffer O(1) 精确，不量化）：驱动 `harea` 容器/`h_handle`
    /// 布局量程的唯一真源。横向滚动条读取实测 `h_handle.max_offset().x`（= 本宽 −
    /// 文本区可视宽），二者同源且一致——不再有「估算 + 64px 量化」的第二份量程。
    content_w_px: f32,

    // —— 主题色快照 ——
    bg: Hsla,
    fg: Hsla,
    gutter_fg: Hsla,
    sel_bg: Hsla,
    /// 单击同词高亮：聚焦词底色（`colors.editor_word_hl_click_bg`，见 `refresh_metrics`）。
    word_hl_click_bg: Hsla,
    /// 单击同词高亮：其它相同词底色（`colors.editor_word_hl_click_peer_bg`）。
    word_hl_click_peer_bg: Hsla,
    /// 双击同词高亮：聚焦词底色（`colors.editor_word_hl_dbl_bg`）。
    word_hl_dbl_bg: Hsla,
    /// 双击同词高亮：其它相同词底色（`colors.editor_word_hl_dbl_peer_bg`）。
    word_hl_dbl_peer_bg: Hsla,
    /// 已折叠行的整行底色（`colors.editor_fold_bg`、比选区淡，见 `refresh_metrics`）。
    fold_bg: Hsla,
    /// 光标所在行（持焦且 selection head 落行内）的整行高亮底色
    /// （`colors.editor_active_line_bg`，与折叠行同色，见 `refresh_metrics`）。
    active_line_bg: Hsla,
    caret_color: Hsla,

    // —— IME ——
    marked_range: Option<Range<usize>>,
    /// IME 组合撤销合并（本线）：组合期间每次更新（Atomic）逐条压栈（安全兜底），
    /// 组合提交时 `truncate_to` 截断回该深度并重建「整段组合 = 单一撤销单元」。
    /// `Some(depth)` = 组合进行中（起点锚定的**已提交**事务数，见
    /// `view/input.rs::begin_ime_compose`）；`None` = 非组合。
    ime_compose_undo_depth: Option<usize>,
    /// 组合开始前的净编辑锚点：`(替换起点, 组合前被替换文本, 组合前选区)`。组合提交
    /// 时据此重建单条净 `Edit`（起点 + 组合前旧文本 + 最终提交文本）。
    ime_compose_anchor: Option<(usize, String, (usize, usize))>,
    /// 最近一次编辑的字节区间 `(start, old_end, new_end)`（当前文本坐标），
    /// 由插入/撤销/重做写，供预览增量同步取走累积 dirty。
    last_edit: Option<(usize, usize, usize)>,
    /// 字号覆盖（px，`None` = 主题默认）。
    font_override: Option<f32>,

    // —— 交互状态 ——
    dragging: bool,
    /// 光标闪烁相位状态机（本批 Pattern 1：收敛自 editor/interaction.rs 与
    /// wysiwyg/core.rs 两份同构实现，字段/常量/循环/kick/caret_shown_now/翻转/keep
    /// 判定全部下沉 `editor_core::caret::CaretPhase`；`flip_when_blurred=false`）。
    caret: editor_core::caret::CaretPhase,
    focus_registered: bool,
    element_bounds: Bounds<Pixels>,
    /// 拖选帧级合并（B2）：`on_mouse_move` 只记**最新拖点**（编辑区本地点），下一帧
    /// `render` 开头 `flush_pending_drag` 统一换算/落地选区——鼠标事件可比帧快得多，
    /// 不再逐事件重复 offset 换算 + set_head + emit + notify（对齐 scrollbar
    /// `pending_target`→prepaint 落地先例的视图层等价物）。
    pending_drag: Option<Point<Pixels>>,
    /// mousedown 起点（窗口坐标）：用于位移阈值抖动过滤，防双击/三击选区被亚像素
    /// move 坍缩（高采样率鼠标在按下-抬起间发出 1px 级 move，若照旧落 `pending_drag`
    /// 会把选区头改写成点击字位，见 `interaction.rs::DRAG_START_THRESHOLD_PX`）。
    /// 首次越过阈值即置回 `None`（此后拖选与既有逐字符语义完全一致）；与
    /// `dragging`/`pending_drag` 同一生命周期（`cancel_mouse_drag` 复位）。
    drag_origin: Option<Point<Pixels>>,
    /// 同词高亮钉（`None` = 未钉/已清除）。只在 `on_mouse_down` 重算；拖选/键盘移动
    /// 不改（定格到下次点击）。渲染时 `row_word_layers` 对每个可见逻辑行**现扫**该词的
    /// 整词 run 切成该行的 word 层（O(可见字节)/帧、与文档规模无关，无全文扫描）；
    /// **word 层恒渲染**（2026-12-08 用户三连决策：坍缩=现状 focus/peer 整词；非空选区
    /// =三档片段镜像——锚片段选区色 2 档、peer 片段 1 档、整词基础 0 档，统一一套不随
    /// mode），`merge_highlights` 内 word 层不盖过选区底，见
    /// [`super::view::rows::CodeEditor::row_highlight_override`] / render.rs。
    word_hl: Option<WordHlPin>,
    /// （仅测试）行级即时扫 memo 的**命中**计数（`row_word_layers` 每命中一次 +1）：供
    /// wrap 多段复用 / 滚动帧复用断言与探针测「memo 命中态」。
    #[cfg(test)]
    word_hl_memo_hits: Cell<u64>,
    /// （仅测试）`flush_pending_drag` 落地次数（每帧至多一次）。
    #[cfg(test)]
    drag_flush_calls: Cell<usize>,
    /// （仅测试）Long/Extreme 行请求整行 `row_layout` 的次数（应恒 0：新几何helper
    /// 走 `RowCumWidths` / 窗口化路径，不整行 shape；撤防护即计数 > 0 判别）。
    #[cfg(test)]
    long_row_layout_requests: Cell<usize>,
    /// 横向内容的**尾部留白**（px；默认 0）：仅当最宽行**溢出**可视区时才追加到
    /// `content_w_px` 之后——滚到底后最后一个字符与右裁切缘之间留出该空隙，不再贴缘
    /// 被裁/难以点中（数学编辑卡长公式专用；主编辑器保持 0 = 行为不变）。
    hscroll_tail_gap: f32,

    /// ListState 固定窗口的**首行绝对行号**：ListState 的 item_ix 是窗口内的相对下标，
    /// 绝对行 = `window_base + item_ix`（所有滚动/命中/行号/量程都以绝对行为准）。
    /// 目标滚出窗口即重定位本字段（`reset(LIST_WINDOW_ROWS)`，O(窗口)），不改文档。
    window_base: usize,
    /// 恒 true 的「像素级确定性量程」（固定窗口虚拟化，已去布尔）：条目不预铺
    /// uniform，纵向量程由滚动换算 + `ScrollbarHandle.content_height = 全文行数×
    /// 行高` 承担，不存在换宽/陈旧 size_hint 的量程坍缩（若未来恢复
    /// `pixel_scroll=false` 的小文档 List 委托，需重新加回该布尔与死分支）。
    /// 用户请求的纵向滚动位置（内容 px，全文绝对坐标），与纵向滚动条句柄共享
    /// （`Rc<Cell<f32>>`，见 [`VerticalScrollHandle`]）。滚动条拖动只写这里，render
    /// 每帧按它重定位窗口；键盘/滚轮/跳转经 [`Self::scroll_to_px`] 同步落窗口。
    desired_scroll: std::rc::Rc<Cell<f32>>,
    /// 指标未就绪（`line_height`=0 / `metrics_ready=false`）期间经 `scroll_to_line` 暂存的
    /// 目标**逻辑行**：首帧 paint 前 `scroll_to_line` 无法按真实行高换算 px（回退 1.0 会
    /// 写出错 px，随后真实指标落地时被 `apply_desired_to_window` 重映射到 `N/真实行高` 行
    /// ——真机「md 重开：编辑区被拉回顶端 47→2」根因），故先存逻辑行、`refresh_metrics`
    /// 就绪后按真实行高落地；`None` = 无暂存（绝大多数）。
    pending_scroll_line: Option<usize>,

    // —— 配置 ——
    /// 文档是否只读（宿主标志）：只读时替换按钮置灰、替换动作 no-op，禁止在只读缓冲上
    /// 落编辑。默认 `false`；shell（EPUB/PDF 只读预览等）经 [`Self::set_readonly`] 设置。
    readonly: bool,
    tab_size: usize,
    /// 代码折叠（视图层投影：视觉行 ↔ 逻辑行映射；不改 Rope）。
    folds: FoldMap,
    /// 自动探测的「可折叠候选」（gutter 默认指示器 + 点击/快捷键折叠的区间来源）。
    /// 只对 ≤ [`FOLD_CANDIDATE_FULL_MAX_LINES`] 行的文档整篇维护（超大文档手动折叠）。
    /// 候选可与 `folds`（已激活折叠）共存/嵌套，仅作「这里能折」的提示，不参与视觉映射。
    fold_candidates: Vec<Fold>,
    /// 跨行括号配对（括号标尺竖线）：`{()}`/`[]`/`()` 每条跨行配对一根竖线，
    /// 从开括号列画到闭括号行。≤ 200k 行整篇扫描，随编辑/行数变化增量维护。
    bracket_pairs: Vec<BracketPair>,
    /// 括号**字符**嵌套层级表（括号文本着色，对齐 VS Code bracketPairColorization）：
    /// 与 `bracket_pairs` 同一次扫描落地（≤ 200k 行整篇维护、随编辑增量平移），按
    /// `(line, col)` 升序。`build_rows` 按行二分取出该行括号字符、用
    /// `bracket_guide_palette[depth % 3]` 覆前景色（与引导线同色池）。
    bracket_char_depths: Vec<BracketChar>,
    /// （增量用）本次落地扫描时 fold 扫描器的「栈清空边界」行（升序）。从任一
    /// 边界以全新状态续扫与整篇扫描逐位一致，是增量重算的断点来源（见
    /// [`crate::editor::fold::scan_fold_segment`]）。
    fold_boundaries: Vec<usize>,
    /// （增量用）括号扫描器的「栈空 + 不在块注释内」边界行（升序），用途同上。
    bracket_boundaries: Vec<usize>,
    /// （增量用）fold 扫描器的「入口栈快照」网格（行 → 处理前行状态）：**栈永不清空**
    /// 文档（深嵌套/未闭括号）的替代断点，供增量起点还原 / 汇聚校验，不透明透传
    /// （见 `crate::editor::fold::FoldSnapshot` 与 ⑦ 打字卡顿修复）。
    fold_snapshots: Vec<(usize, crate::editor::fold::FoldSnapshot)>,
    /// （增量用）括号扫描器的「入口栈快照」网格，用途同上（见
    /// `crate::editor::fold::BracketSnapshot`）。
    bracket_snapshots: Vec<(usize, crate::editor::fold::BracketSnapshot)>,
    /// 折叠候选 / 括号配对的**后台刷新**版本号：每次请求 +1；后台任务回来时若
    /// 版本已过期（期间又编辑/又请求）则丢弃旧结果、用最新快照重跑一轮。
    scan_epoch: u64,
    /// 是否已有一轮后台刷新在进行（单飞：防止连续输入堆积多个任务）。
    scan_inflight: bool,
    /// 编辑后待刷新：下一帧 render 挂起一次后台刷新（替代原同步整篇重扫）。
    scan_dirty_edit: bool,
    /// 大文档（> `LINE_STATS_FULL_MAX_LINES` 行）`Buffer::new`/`set_text` 抽样占位行的
    /// 后台补全是否已触发过（单次，防「已编辑守卫跳过 apply 后永久重试」）。
    /// 每次整篇替换（`reset_document_impl`）复位为 false，让新文档各获一次补全机会。
    stats_completion_attempted: bool,
    /// （仅测试）后台统计/形状补全任务的 spawn 次数（防重复后台循环判别式）。
    #[cfg(test)]
    stats_completion_spawns: Cell<usize>,
    /// （增量用）自上落地后累计的**单个**受影响行段
    /// `(line_a 编辑前行号, min_stop 新坐标首个未受影响行, delta 净行增量)`；
    /// 多个编辑段累积时置 [`Self::scan_multi_edit`]（退整篇重扫），落地后清空。
    scan_pending_edit: Option<(usize, usize, i64)>,
    /// （增量用）自上落地后累积了 **≥2** 个未落地编辑段 → 增量前提不成立，
    /// 下一轮后台刷新退化为整篇扫描（正确性兜底）；落地后复位。
    scan_multi_edit: bool,
    /// 垂直标尺线颜色（主题 `muted_foreground` 派生，refresh_metrics 设置；
    /// 已验证可见——行号列同款）。不依赖 `border`（可能为透明默认值）。
    ruler_color: Hsla,
    /// 括号标尺竖线颜色（更淡的次要前景）。
    guide_color: Hsla,
    /// 点亮竖线颜色 = VSCode 默认 active 灰 `guide_active`（`refresh_metrics` 设置；
    /// **勿抽进 config**——用户已明确回滚过颜色抽取）。
    active_guide_color: Hsla,
    /// 括号引导线 **3 色循环池**（bracket guides，VSCode 口径）：`refresh_metrics` 从
    /// `theme colors.bracket_guide_palette` 拷贝；bracket 叠加层按 `depth % 3` 取色、
    /// active 段 alpha 1.0 / inactive 0.3。与缩进引导线灰系（`guide_color`）区分两条线系。
    bracket_guide_palette: [Hsla; 3],
    /// （仅测试）`apply_live_replay`（方案2 op 重放主路径）成功调用次数——每个测试的
    /// `CodeEditor` 都是新实例、字段从 0 起，比进程级静态计数在串行/并行测试下都确定。
    live_replay_calls: Cell<usize>,
    /// （仅测试）`apply_replaces`（行级 diff 兜底）非空调用次数——同上，实例级确定性。
    apply_replaces_calls: Cell<usize>,
    /// （仅测试）后台折叠候选/括号配对落地的**增量**次数（增量前提成立的刷新轮次）。
    #[cfg(test)]
    scan_inc_landings: Cell<usize>,
    /// （仅测试）后台折叠候选/括号配对落地的**整篇**次数（兜底/打开收尾轮次）。
    #[cfg(test)]
    scan_full_landings: Cell<usize>,

    // —— 编辑区内查找（Ctrl+F / F3）——
    /// 查找状态机/匹配表/导航（纯逻辑，见 `crate::editor::find`）。
    find: crate::editor::find::FindOverlay,
    /// 查找输入框「文本变化 → 置脏 + 防抖」订阅句柄（首开时懒创建）。
    _find_sub: Option<gpui::Subscription>,
    /// 查找「非当前匹配」高亮底色（主题 `editor_find_match_bg`，见 `refresh_metrics`）。
    find_match_bg: Hsla,
    /// 查找「当前命中」高亮底色（主题 `editor_find_current_bg`，见 `refresh_metrics`）。
    find_current_bg: Hsla,
    /// 是否已有一轮大档后台 find 扫描在进行（单飞：连续输入不堆积多个后台任务；
    /// 镜像 [`Self::scan_inflight`] 折叠扫描的同一姿势）。代际合并用 `FindOverlay`
    /// 的 `scan_epoch`（`invalidate` 每次 +1）判新弃旧，不另设字段。
    find_async_inflight: bool,
    /// 是否已有一轮大档「全部替换」后台扫描在进行（单飞，镜像 `find_async_inflight`；
    /// 连续点击「全部替换」不堆积多个后台任务）。代际合并用同一 `find.scan_epoch`：
    /// 扫描期间编辑/改词/关条 → 结果作废不应用（旧结果的 `scan_epoch` 已失配）。
    find_replace_all_inflight: bool,
    /// 惰性撤销/重做后台重建是否在途（单飞）：大档替换事务不持全文 Rope（只持匹配表），
    /// undo/redo 时**后台重建**目标全文 → 主线程 O(1) 换装（见 `editing.rs`/`find_goto.rs`
    /// rebuild）。重建期间再按 undo/redo 直接忽略（栈态就绪后按一次即生效——防重建基准
    /// 错位）；落地前 buffer id/版本已变 → 放弃并归还事务（守卫）。
    lazy_replace_inflight: bool,
    /// （仅测试）最近一次大档「全部替换」后台化的**主线程提交墙钟**（ms）——
    /// [`Self::finish_replace_all_background`] 的整树交换 + 派生失效段耗时（判别式探针：
    /// 撤 O(1) 交换改回 `apply_edit_synced` 全行扫 → 大档升至 ~4200ms → 红）。
    #[cfg(test)]
    replace_all_commit_ms: Cell<f64>,
    /// （仅测试）最近一次大档「全部替换」撤销的**整树 Rope 回退墙钟**（ms）——editing
    /// `undo` 的 `tx.revert_text` 分支耗时（判别式：撤 Rope 回退改回 `replace_region` 重放
    /// → 大档升至 ~4100ms → 红）。
    #[cfg(test)]
    undo_rope_revert_ms: Cell<f64>,
    // —— 长文档阅读导航（概览标尺 + Sticky Scroll，2026-12-04）——
    /// Sticky Scroll 的「块头行」缓存：合并自折叠候选（`Fold.start/end`）与括号配对
    /// （`BracketPair.open_line/close_line`），按 `start` 升序、`(start, end)` 半开区间，
    /// **同 start 去重取 end 最大者**（折迭/括号同块重叠只留一份）。随折叠/括号扫描落地
    /// 刷新（见 [`Self::rebuild_sticky_headers`]），帧内祖先链只做一次无分配扫描
    /// （O(start<top 的块头数)，见 [`Self::ancestor_chain`]）。空 = 无块头
    /// （纯文本 / 超大文档扫描清空）→ Sticky 不钉。
    sticky_headers: Vec<(usize, usize)>,
    /// Sticky 祖先链的 `end` 段树索引（iterative seg tree，range-max end）与 `size`
    /// （扩至 2 的幂）：由 [`Self::rebuild_sticky_headers`] 与 `sticky_headers` 同步构建，
    /// 供 [`Self::ancestor_chain`] 的「首个 end>top」O(log N) 查询——把每帧祖先链从
    /// O(start<top 的块头数) 退化为 O(log + 被钉数)。`sticky_headers` 空 → 空树。
    sticky_end_tree: Vec<usize>,
    /// [`Self::sticky_end_tree`] 的叶子数（2 的幂；0 = 空树），段树建树必须。
    sticky_seg_size: usize,
    /// 最近一帧算出的应钉**祖先链**（外层→内层块头行，见 [`Self::compute_sticky_chain`]；
    /// 渲染写入，命中换算 / 点击跳转 / DIAG 探针读）。空 = 不钉、不占高度。
    sticky_chain: Vec<usize>,
    /// 最近一次 render 同步观察到的主题明暗（变化 → 全局/括号样式修订 +1）。
    last_theme_dark: Option<bool>,
    /// 查找输入框实体（`ui::InputState`，IME/编辑/焦点自理；首次打开懒创建）。
    find_input: Option<gpui::Entity<ui::input::InputState>>,
    /// find 卡片图标按钮的悬停提示状态（按钮内 hover + 卡片内小浮层）。
    find_tip: FindTipState,
    /// 查找替换输入框实体（`ui::InputState`，IME/编辑/焦点自理；首次打开懒创建）。
    find_replace: Option<gpui::Entity<ui::input::InputState>>,
    /// 查找替换输入框「文本变化向 / Enter 单处替换」订阅句柄（首开时懒创建）。
    _find_replace_sub: Option<gpui::Subscription>,
    /// 查找替换串（与替换输入框文本同步；关条后保留供下次复用，同 `find.query` 持久化）。
    find_replace_text: String,
    // —— 编辑区内跳转行（Ctrl+G）——
    /// 跳转行状态机/输入缓存/防抖代号/内联提示（纯逻辑，见 `crate::editor::goto`）。
    goto: crate::editor::goto::GoToOverlay,
    /// 跳转行输入框「文本变化 → 置脏 + 防抖」订阅句柄（首开时懒创建）。
    _goto_sub: Option<gpui::Subscription>,
    /// 跳转行输入框实体（`ui::InputState`，IME/编辑/焦点自理；首次打开懒创建）。
    goto_input: Option<gpui::Entity<ui::input::InputState>>,
}

// -------------------------------------------------------------------------
// 单击/双击同词高亮（word highlight）：pin 状态 + 可见逻辑行即时扫（O(可见字节)/帧、
// 无全文扫描。渲染期 `row_word_layers` 每行现扫该词整词 run，见 rows.rs）。
// -------------------------------------------------------------------------

impl CodeEditor {
    /// 记录同词高亮钉（O(1) 设置，**无任何扫描**——可见逻辑行在渲染期逐行现扫）。
    fn set_word_hl(&mut self, mode: WordHlMode, focus: Range<usize>) {
        // 聚焦词文本快照：同词判定的「词」定义，钉期间不随编辑变化（focus 偏移仍是
        // 渲染时的聚焦标记；编辑后 focus 可能漂移，属遗留风险，见简报）。
        let focus_text: String = self.buffer.text().slice(focus.clone()).to_string();
        self.word_hl = Some(WordHlPin {
            mode,
            focus,
            word: Arc::from(focus_text.as_str()),
            line_matches: HashMap::new(),
        });
    }
}

impl CodeEditor {
    /// 测试用度量：`(char_width, line_height, gutter_width)`（px 的 f32）。
    pub fn test_metrics(&self) -> (f32, f32, f32) {
        (
            self.char_width.as_f32(),
            self.line_height.as_f32(),
            self.gutter_width_px.as_f32(),
        )
    }

    /// 测试用：当前等宽字体族。
    pub fn test_mono_font(&self) -> SharedString {
        self.mono.clone()
    }

    /// 测试用：A1 WordWrap 开关状态。
    pub fn test_wrap_enabled(&self) -> bool {
        self.wrap
    }

    /// 测试用：A1 WordWrap 段总数（`WrapIndex::total_rows`；未修正行占位下可为
    /// 估计值，可见窗行被 `build_rows` 惰性修正后收敛真值）。
    ///
    /// **P4/ISSUE#3**：wrap=false 时段表不再被维护（门控守卫后可为过期/空表）→ 按
    /// 折叠可视行恒等口径返回（1 逻辑行 = 1 段，与 C1 断言一致）；wrap=true 读段表真值。
    pub fn test_wrap_total_rows(&self) -> usize {
        if self.wrap {
            self.wrap_index.total_rows()
        } else {
            self.folds.visual_line_count().max(1)
        }
    }

    /// 测试用：P4/D8 段表是否已全量收敛（`total_rows == Σ(boundaries+1)` 精确；
    /// 后台摊平 `converge_wrap_segments` 跑完）。
    pub fn test_wrap_is_converged(&self) -> bool {
        self.wrap_index.is_converged()
    }

    /// 测试用：P4/D8 后台收敛前沿（下一个待 shape 校正的可视行；= 可视行数 = 已收敛）。
    pub fn test_wrap_converge_next(&self) -> usize {
        self.wrap_index.converge_next()
    }

    /// 测试用：P4/D8 设后台收敛每帧行预算（越大收敛越快；默认 64。置 0 禁用收敛）。
    pub fn test_set_wrap_converge_budget(&mut self, rows: usize) {
        self.wrap_converge_budget = rows;
    }

    /// 测试用：P4/C11 —— 全局段/视觉行下标 → gutter 显示 `(行号值, 折叠箭头)`。
    /// 与渲染 `gutter_items_for` 同源（`gutter_seg_display`）：wrap 续段行号值 = `None`
    /// （空白）、无箭头；段 0 / wrap=false = 逻辑行号。
    pub fn test_gutter_seg(&self, vix: usize) -> (Option<usize>, Option<bool>) {
        self.gutter_seg_display(vix)
    }

    /// 测试用：P4/ISSUE#2 —— 「偏好列记忆」目标列（wrap=true 为**段相对**字符列；
    /// 与 `interaction.rs` 鼠标点击/拖选写 `preferred_column` 同源；wrap=false 为行级列）。
    pub fn test_preferred_goal_for_offset(&self, window: &mut Window, offset: usize) -> u32 {
        self.preferred_goal_for_offset(window, offset)
    }

    /// 测试用：A1 WordWrap 当前断行宽（px）。
    pub fn test_wrap_width_px(&self) -> f32 {
        self.wrap_width_px
    }

    /// 测试用：A1 WordWrap 段表是否待重算（`set_soft_wrap` / 换宽置位）。
    pub fn test_wrap_index_dirty(&self) -> bool {
        self.wrap_index.is_dirty()
    }

    /// 测试用：A1 WordWrap 可视行 `vis` 的段数（`WrapIndex::segment_count`）。
    pub fn test_wrap_segment_count(&self, vis: usize) -> usize {
        self.wrap_index.segment_count(vis)
    }

    /// 测试用：A1 WordWrap 命中换算（`offset_at_point` 段内 `closest_index_for_position`；
    /// `(x, y)` 为元素本地坐标，y 落在第几段即命中该段）。C5 判别用。
    pub fn test_offset_at_point(&self, window: &mut Window, x: f32, y: f32) -> usize {
        self.offset_at_point(point(px(x), px(y)), window)
    }

    /// 测试用：逻辑行 wrap 段字节区间（`row_wrap_layout_ref` + `wrap_segment_ranges`；
    /// 行内字节、`[0]` = 首段）。空行/未 shape → 单段 `[0..len]`。
    pub fn test_wrap_ranges(
        &self,
        window: &mut Window,
        logical: usize,
    ) -> Vec<std::ops::Range<usize>> {
        match self.row_wrap_layout_ref(window, logical) {
            Some(wl) => crate::editor::wrap::wrap_segment_ranges(&wl),
            None => {
                let line_start = self.buffer.line_start(logical);
                let line_end = self.buffer.line_end(logical);
                vec![0..line_end.saturating_sub(line_start)]
            }
        }
    }

    /// 测试用：全局段下标 → `(可视行, 段内下标)`（`WrapIndex::line_of_seg`；C12 用）。
    pub fn test_wrap_line_of_seg(&self, seg: usize) -> (usize, usize) {
        self.wrap_index.line_of_seg(seg)
    }

    /// 测试用：可视行首段的全局段下标（`WrapIndex::segment_of_visual`；P2 续段锚定用）。
    pub fn test_wrap_segment_of_visual(&self, vis: usize) -> usize {
        self.wrap_index.segment_of_visual(vis)
    }

    /// 测试用：当前竖向量程（px）= 全文条目数 × 行高 − 视口（`reach_px`）。
    pub fn test_reach_px(&self) -> f32 {
        self.reach_px()
    }

    /// 测试用：当前视口高（px，`list_state.load_render_bounds` 的视口）。
    pub fn test_viewport_h(&self) -> f32 {
        self.list_state.viewport_bounds().size.height.as_f32()
    }

    /// 测试用：A1 WordWrap 物化窗口内最宽断段（px；C10 横向量程联动输入）。
    pub fn test_wrap_overflow_px(&self) -> f32 {
        self.wrap_overflow_px
    }

    /// 测试用：P4/ISSUE#3 —— `wrap_sync_after_rows` 实际执行体次数（wrap=false 恒 0）。
    #[cfg(test)]
    pub fn test_wrap_sync_calls(&self) -> usize {
        self.wrap_sync_calls
    }

    /// 测试用：wrap 断行 `shape_text` 实际调用次数（Extreme 行不应贡献增量）。
    #[cfg(test)]
    pub(crate) fn test_wrap_shape_requests(&self) -> usize {
        self.wrap_shape_requests.get()
    }

    /// 测试用：逻辑行在当前 wrap 宽度下是否有 `WrappedLine` 缓存/整形结果
    /// （Extreme 单行横向策略应返回 false：不走整行软折行 shape）。
    #[cfg(test)]
    pub(crate) fn test_wrap_layout_present(&mut self, window: &mut Window, logical: usize) -> bool {
        self.wrap_row_layout(window, logical).is_some()
    }

    /// 测试用：撤销（文本变更 → 段表重同步，ISSUE#1 红测通道）。
    #[cfg(test)]
    pub(crate) fn test_undo(&mut self, cx: &mut gpui::Context<Self>) {
        self.undo(cx);
    }

    /// 测试用：重做（文本变更 → 段表重同步，ISSUE#1 红测通道）。
    #[cfg(test)]
    pub(crate) fn test_redo(&mut self, cx: &mut gpui::Context<Self>) {
        self.redo(cx);
    }

    /// 测试用：方向移动（A1 C7：wrap=true 走 `wrapped_vertical_move` 段间路径；
    /// `window` 供断行整形；`dr` = 纵向 ±1，`dc` = 横向 ±1）。
    #[cfg(test)]
    pub(crate) fn test_arrow(
        &mut self,
        select: bool,
        dc: isize,
        dr: isize,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.arrow(select, dc, dr, window, cx);
    }

    /// 测试用：字体度量全量重算次数（含首帧）。指纹未变即跳过，计数应保持不变。
    pub fn test_metric_compute_count(&self) -> usize {
        self.metric_compute_count
    }

    /// 测试用：折叠映射（只读）。
    pub fn test_folds(&self) -> &FoldMap {
        &self.folds
    }

    /// 测试用：程序化添加折叠 `[start, end)`（半开逻辑行）。
    pub fn test_set_fold(&mut self, start: usize, end: usize) {
        self.folds.toggle(start, end);
        // A1 WordWrap：折叠结构变化后段表重同步（与生产 fold 切换同称，C9/D4）。
        self.wrap_sync_after_rows();
    }

    /// 测试用：自动探测的折叠候选（只读）。
    pub fn test_fold_candidates(&self) -> &[Fold] {
        &self.fold_candidates
    }

    /// 测试用：括号标尺配对（只读）。
    pub fn test_bracket_pairs(&self) -> &[BracketPair] {
        &self.bracket_pairs
    }

    /// 测试用：括号字符层级表（只读）。
    pub fn test_bracket_chars(&self) -> &[BracketChar] {
        &self.bracket_char_depths
    }

    /// 测试用：括号引导线 3 色循环池（只读；行着色与引导线同池断言用）。
    pub fn test_bracket_guide_palette(&self) -> [Hsla; 3] {
        self.bracket_guide_palette
    }

    // -----------------------------------------------------------------
    // 长文档阅读导航：Sticky Scroll 块头选择 / 概览标尺标点（2026-12-04）
    // -----------------------------------------------------------------

    /// 重建 Sticky Scroll 的「块头行」缓存：合并自折叠候选（缩进推断块）与括号配对
    /// （括号推断块），按 `start` 升序，**同 `start` 去重取 `end` 最大者**（两类来源
    /// 常指同一块，只留一份）。在折叠/括号扫描落地的三个站点调用
    /// （`recompute_fold_brackets_full` / 后台刷新落地 / `test_scan_sync_land`）。
    /// 块头「跳过单行作用域」语义在此固化（折迭需 `end > start+1` 即体 ≥1 行；
    /// 括号需 `close > open` 即跨行——均与 Monaco `endLineNumber > startLineNumber+1`
    /// 的「单行作用域不钉」口径一致）。
    fn rebuild_sticky_headers(&mut self) {
        self.sticky_headers.clear();
        // 折叠候选（缩进启发式块：start 行可见、end 行可见、隐藏 (start, end)）。
        for f in &self.fold_candidates {
            if f.end > f.start + 1 {
                self.sticky_headers.push((f.start, f.end));
            }
        }
        // 括号配对（括号推断块：open_line 开行、close_line 闭行，恒跨行）。
        for p in &self.bracket_pairs {
            if p.close_line > p.open_line {
                self.sticky_headers.push((p.open_line, p.close_line));
            }
        }
        // 同 start 去重取 end 最大（相等 start 的折迭/括号对指同一块首行——end 大者
        // 覆盖范围更大、包含关系更稳；去掉则祖先链会重复/次序不稳）。
        self.sticky_headers
            .sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        self.sticky_headers.dedup_by(|a, b| a.0 == b.0);
        // 祖先链的 `end` 段树索引与表同步构建（每帧查询 O(log)，见 [`Self::ancestor_chain`]）。
        let (tree, size) = Self::build_ancestor_index(&self.sticky_headers);
        self.sticky_end_tree = tree;
        self.sticky_seg_size = size;
    }

    /// 祖先链查询用的 `end` 段树索引（iterative segment tree，**range-max**）：
    /// `out.0` = 树数组（`size` 个叶子、`2*size` 槽，槽 0 弃置），`out.1` = 叶子数
    /// （扩至 2 的幂；0 = 空树）。供 [`Self::ancestor_chain`] 的「首个 end>top」查询
    /// ——把每帧祖先链从 O(start<top 的块头数) 退化为 O(log + 被钉数)。由
    /// [`Self::rebuild_sticky_headers`] 与 `sticky_headers` 同步构建。
    pub(crate) fn build_ancestor_index(headers: &[(usize, usize)]) -> (Vec<usize>, usize) {
        let n = headers.len();
        if n == 0 {
            return (Vec::new(), 0);
        }
        let size = n.next_power_of_two();
        let mut tree = vec![0usize; 2 * size];
        for (i, &(_, e)) in headers.iter().enumerate() {
            tree[size + i] = e;
        }
        for i in (1..size).rev() {
            tree[i] = tree[2 * i].max(tree[2 * i + 1]);
        }
        (tree, size)
    }

    /// 在 [`Self::build_ancestor_index`] 的段树上求 `[from, hi)` 内**首个**（最左）
    /// `end > top` 的下标；无 → `None`。每查询 O(log N)。`hi` = 上界（不含；
    /// 调用方传「start < top」的 `partition_point` 下标 p）。
    fn seg_first_gt(
        tree: &[usize],
        size: usize,
        hi: usize,
        from: usize,
        top: usize,
    ) -> Option<usize> {
        if from >= hi || hi == 0 || top == usize::MAX {
            return None;
        }
        fn walk(
            tree: &[usize],
            top: usize,
            from: usize,
            hi: usize,
            node: usize,
            nl: usize,
            nr: usize,
        ) -> Option<usize> {
            if nr <= from || nl >= hi || tree[node] <= top {
                return None;
            }
            if nl + 1 == nr {
                return Some(nl);
            }
            let mid = (nl + nr) / 2;
            if let Some(i) = walk(tree, top, from, hi, 2 * node, nl, mid) {
                return Some(i);
            }
            walk(tree, top, from, hi, 2 * node + 1, mid, nr)
        }
        walk(tree, top, from, hi, 1, 0, size)
    }

    /// 纯函数（Monaco `StickyScrollState.Find` / `GetCandidateStickyLinesIntersecting`
    /// 直移植语义）：给定按 `start` 升序、同 start 已去重的块头区间表（配
    /// [`Self::build_ancestor_index`] 的 `end` 段树索引，由重建站点构建），求 `top` 处的
    /// **祖先链**——全部满足 `start < top < end` 的块头行，**外层 → 内层**（start 升序，
    /// 嵌套块 start 必大于其祖先），长度截断到 `max_lines`（**保留外层、去掉更深层**，
    /// 与 Monaco 逐条外层先加、到上限 break 一致）。无 → 空。
    /// 实现：`partition_point` 定 `start < top` 的前缀上界，再借 `end` 段树 O(log) 逐条
    /// 定位「首个 end > top」块头（最左 = 最外层），收集 `max_lines` 条即停——退化
    /// 闭合块集群不再整段 rev 扫（旧实现 O(start<top 的块头数)，100k+ 头 top 中尾
    /// ≈1.0ms/帧）；边界 `start==top` / `end==top` 不入选。
    pub(crate) fn ancestor_chain(
        headers: &[(usize, usize)],
        end_tree: &[usize],
        seg_size: usize,
        top: usize,
        max_lines: usize,
    ) -> Vec<usize> {
        if headers.is_empty() || top == 0 || max_lines == 0 {
            return Vec::new();
        }
        let p = headers.partition_point(|&(s, _)| s < top);
        if p == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut from = 0usize;
        let mut last = usize::MAX;
        while out.len() < max_lines {
            match Self::seg_first_gt(end_tree, seg_size, p, from, top) {
                Some(idx) => {
                    let start = headers[idx].0;
                    // 相邻同 start（异常输入兜底；生产已重建去重）只取一份，
                    // 语义与旧「降序扫 + `s==last` 跳过」一致（输出值同为首行号）。
                    if start != last {
                        out.push(start);
                        last = start;
                    }
                    from = idx + 1;
                }
                None => break,
            }
        }
        out
    }

    /// Sticky 链条的**条数上限** = `min(config STICKY_SCROLL_MAX_LINES(夹 1..=20),
    /// 视口高 25% 圈整行数)`（Monaco OnResize 同款：`round(高度/行高×0.25)`）。无钉头、
    /// Sticky 关闭 → 不调用（空链）。
    pub(super) fn sticky_cap(&self, view_h: f32) -> usize {
        let lh = self.line_height.as_f32().max(1.);
        let pct_lines = ((view_h / lh) * 0.25).round().max(1.) as usize;
        config::layout::STICKY_SCROLL_MAX_LINES
            .clamp(1, 20)
            .min(pct_lines)
    }

    /// 当前应钉的**祖先链**（外层→内层）：Sticky 关闭 / 无块头 → 空。渲染每帧据此
    /// 同时写入 `self.sticky_chain`（命中换算 / 点击跳转 / DIAG 共用同一帧快照）。
    /// `view_h` = 编辑区可视高（px，链长上限 25% 视口行数用）。
    pub(super) fn compute_sticky_chain(&self, view_h: f32) -> Vec<usize> {
        if !self.sticky_scroll {
            return Vec::new();
        }
        let top = self.viewport_top_line();
        let cap = self.sticky_cap(view_h);
        Self::ancestor_chain(
            &self.sticky_headers,
            &self.sticky_end_tree,
            self.sticky_seg_size,
            top,
            cap,
        )
    }

    /// 当前钉头占用高度（px = 实际钉行数 × 行高）：无钉头 / Sticky 关闭 → 0
    /// （不占、不偏移）。内容叠层据此整体下移、滚动量程经 ListState 视口
    /// （`view − sticky_px`）同步扣除。读本帧渲染快照 `self.sticky_chain`。
    pub(super) fn sticky_px(&self) -> f32 {
        self.sticky_chain.len() as f32 * self.line_height.as_f32().max(1.)
    }

    /// 概览标尺的全文命中行列表（升序、去重）：find 可见 + 有匹配才产；无 → 空。
    /// 匹配表按字节升序 → 逐条 `line_of_offset` 单调，同行使 `last` 去重。
    pub(super) fn find_hit_lines(&self) -> Vec<usize> {
        if !self.find.is_active(self.buffer.version()) {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.find.matches.len());
        let mut last = usize::MAX;
        for m in &self.find.matches {
            let line = self.buffer.line_of_offset(m.start);
            if line != last {
                out.push(line);
                last = line;
            }
        }
        out
    }

    /// 概览标尺标点 `(轨道内纵向占比 t ∈ 0..1, 是否当前命中)`：命中行 → 视觉行 → 以
    /// 其对「全文条目数」的比例作 t（行高在分子分母同时约去 → 与行高/窗口无关，纯文档
    /// 位置分数，VSCode 同款）。竖向滚动条按其轨道高映射（与滚动条同视口口径，无比例
    /// 漂移）。无匹配 → 空。
    ///
    /// **密度画像路径**（大档后台全扫 + 命中超上限）：[`FindOverlay::buckets`] 非空且
    /// `capped` 时，按桶画**跨全档密度标记**（t = 桶中心行/全文行数；有命中的桶才画，
    /// 有界 ≤ [`FIND_BUCKETS`] 个）并叠加当前命中的 accent 单标记——治「高频词全部落
    /// 档首 → 标尺聚顶不可见」：高频词分布借此展现在整条轨道。无 buckets（小档/未发生
    /// cap/全量命中少）→ 保持既有逐条 individual marker（`overview_ruler_marks_find_hits`
    /// 等既有测试仍绿）。
    pub(super) fn ruler_markers(&self) -> Vec<(f32, bool)> {
        let total = self.scroll_item_count() as f32;
        if total <= 0. {
            return Vec::new();
        }
        // 桶密度画像路径（见 doc 注释）：只画有命中的桶 + 当前命中 accent 单标记。
        if !self.find.buckets.is_empty() && self.find.capped {
            let mut out = Vec::new();
            let n = self.find.buckets.len().max(1);
            let lines = self.find.bucket_lines.max(1);
            for (b, &hits) in self.find.buckets.iter().enumerate() {
                if hits == 0 {
                    continue;
                }
                let center = (((b as f64 + 0.5) * lines as f64 / n as f64).round() as usize)
                    .min(lines.saturating_sub(1));
                let t = (self.folds.visual_row(center) as f32 / total).clamp(0., 1.);
                out.push((t, false));
            }
            // 叠加当前命中 accent 单标记（沿用现状语义：当前命中从密度标尺中拨出）。
            if let Some(cur_line) = self
                .find
                .current
                .and_then(|i| self.find.matches.get(i))
                .map(|m| self.buffer.line_of_offset(m.start))
            {
                let t = (self.folds.visual_row(cur_line) as f32 / total).clamp(0., 1.);
                out.push((t, true));
            }
            return out;
        }
        // 个体路径（既有语义逐字节不变）：命中行逐条标记，当前命中 accent。
        let cur_line = self
            .find
            .current
            .and_then(|i| self.find.matches.get(i))
            .map(|m| self.buffer.line_of_offset(m.start));
        let mut out = Vec::with_capacity(self.find.matches.len());
        let mut prev = usize::MAX;
        for m in &self.find.matches {
            let line = self.buffer.line_of_offset(m.start);
            if line == prev {
                continue; // 同行多命中 → 只画一枚标点（t 相同，重叠无意义）
            }
            prev = line;
            let t = (self.folds.visual_row(line) as f32 / total).clamp(0., 1.);
            out.push((t, cur_line == Some(line)));
        }
        out
    }

    /// 测试用：当前缓冲行宽统计是否仍为「抽样占位」态（大文档 `set_text` 后后台补全
    /// 的判别式观测信号；占位 → 真统计 apply 之间为 true）。
    pub fn test_buffer_stats_pending(&self) -> bool {
        self.buffer.stats_pending()
    }

    /// 测试用：当前缓冲 `DocumentShape` 是否仍为近似/漂移态。
    pub fn test_buffer_shape_estimated(&self) -> bool {
        self.buffer.shape().is_estimated()
    }

    /// 测试用：后台统计/形状补全任务的 spawn 次数（防重复后台循环判别式）。
    #[cfg(test)]
    pub(crate) fn test_stats_completion_spawns(&self) -> usize {
        self.stats_completion_spawns.get()
    }

    /// 测试用：主高亮器 `full_reparse` 累计次数（Sticky 不得使其增长）。
    #[cfg(test)]
    pub(crate) fn test_highlighter_reparse_count(&self) -> usize {
        self.highlighter.test_reparse_count()
    }

    /// 测试用：主高亮器 syntect `parse_line` 调用累计次数。
    #[cfg(test)]
    pub(crate) fn test_highlighter_parse_count(&self) -> usize {
        self.highlighter.test_syntect_parse_count()
    }

    /// 测试用：主高亮器当前缓存锚点行 `base()`（Sticky 只读复用不得改动）。
    #[cfg(test)]
    pub(crate) fn test_highlighter_base(&self) -> usize {
        self.highlighter.base()
    }

    /// 测试用：主高亮器当前 pending 窗口（Sticky 只读复用不得改动）。
    #[cfg(test)]
    pub(crate) fn test_highlighter_pending(&self) -> Option<(usize, usize, usize)> {
        self.highlighter.pending()
    }

    /// 测试用：清空主高亮器缓存（模拟整篇替换/换语言后的 `force_full` 空缓存态）。
    #[cfg(test)]
    pub(crate) fn test_invalidate_highlighter(&mut self) {
        self.highlighter.invalidate();
        self.hl_top_fill_pending = None;
        self.hl_top_fill_denied = None;
    }

    /// 测试用：清空 Sticky 钉头样式缓存（强制下一次 `sticky_row_styles` 走 miss/reuse）。
    #[cfg(test)]
    pub(crate) fn test_clear_sticky_hl_cache(&mut self) {
        self.sticky_hl_cache.clear();
    }

    /// 测试用：清空 RowCache（验证缺口行不写缓存/`显式计数基线`，不影响高亮器/样式存储）。
    #[cfg(test)]
    pub(crate) fn test_clear_row_cache(&mut self) {
        self.row_cache = RowCache::default();
    }

    /// 测试用：Sticky 复用统计 `(主缓存命中, 快照命中, 临时解析兜底)`。
    #[cfg(test)]
    pub(crate) fn test_sticky_reuse_stats(&self) -> (u64, u64, u64) {
        self.sticky_reuse_stats
    }

    /// 测试用：当前缓冲版本号（顶部过扫登记键校验）。
    #[cfg(test)]
    pub(crate) fn test_buffer_version(&self) -> u64 {
        self.buffer.version()
    }

    /// 测试用：当前待发布高亮脏槽（见 [`Self::hl_dirty`]）。
    #[cfg(test)]
    pub(crate) fn test_pending_hl_dirty(&self) -> Option<(usize, usize, i64)> {
        self.hl_dirty.map(HlDirty::as_tuple)
    }

    /// 测试用：当前顶部过扫待补登记（见 [`Self::hl_top_fill_pending`]）。
    #[cfg(test)]
    pub(crate) fn test_hl_top_fill_pending(&self) -> Option<(usize, usize, u64)> {
        self.hl_top_fill_pending
    }

    /// 测试用：当前顶部过扫预算拒绝 no-retry 登记（见 [`Self::hl_top_fill_denied`]）。
    #[cfg(test)]
    pub(crate) fn test_hl_top_fill_denied(&self) -> Option<(usize, usize, u64)> {
        self.hl_top_fill_denied
    }

    /// 测试用：只读判定可见行窗口延后计划（验证「可见行进入顶部缺口 → Deferred」）。
    #[cfg(test)]
    pub(crate) fn test_hl_accept_visible(
        &mut self,
        lo: usize,
        hi: usize,
        visible_lo: usize,
    ) -> crate::editor::highlight::VisibleAccept {
        self.highlighter.accept_deferred_with_visible(
            &self.buffer,
            lo,
            hi,
            HL_LOOKBACK_LINES,
            visible_lo,
        )
    }

    /// 测试用：主 Markdown 滤镜样式修订号（Sticky/滚动不得使其 churn）。
    #[cfg(test)]
    pub(crate) fn test_md_style_epoch(&self) -> u64 {
        self.md_decor.style_epoch()
    }

    /// 测试用：Sticky 钉头样式缓存统计 `(命中, 未命中, 条目数)`。
    #[cfg(test)]
    pub(crate) fn test_sticky_hl_cache_stats(&self) -> (usize, usize, usize) {
        self.sticky_hl_cache.stats()
    }

    /// 测试用：走生产 `sticky_row_styles` 取某逻辑行钉头最终样式段。
    #[cfg(test)]
    pub(crate) fn test_sticky_row_styles(
        &mut self,
        row: usize,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.sticky_row_styles(row).as_ref().clone()
    }

    /// 测试用：当前缓冲整篇最宽行（宽度单位，直读 Buffer 行宽直方图 O(1) 真值——
    /// 占位态是采样估计、apply 后是精确值）。
    pub fn test_buffer_max_line_units(&self) -> usize {
        self.buffer.max_line_units()
    }

    /// 测试用：Sticky 块头缓存（合并折叠候选 + 括号配对，升序、同 start 去重）。
    pub fn test_sticky_headers(&self) -> &[(usize, usize)] {
        &self.sticky_headers
    }

    /// 测试用：当前应钉**祖先链**（外层→内层；按当前滚动顶现算、与渲染同一条纯函数
    /// ——不读「上一帧渲染快照」`self.sticky_chain`，避免测试在滚动与下一帧渲染之间
    /// 的窗口期读到陈旧值造成非确定性）。`view_h` 取当前列表视口高（渲染同口径）。
    pub fn test_sticky_chain(&self) -> Vec<usize> {
        self.compute_sticky_chain(self.list_viewport_height())
    }

    /// 测试用：当前应钉的最内层块头行（链尾；现算同上；`None` = 不钉）。
    pub fn test_sticky_header(&self) -> Option<usize> {
        self.test_sticky_chain().last().copied()
    }

    /// 测试用：当前钉头占高（px = 链长 × 行高，现算同上）。
    pub fn test_sticky_px(&self) -> f32 {
        self.test_sticky_chain().len() as f32 * self.line_height.as_f32().max(1.)
    }

    /// 测试用：喂给竖向滚动条 `track_markers` 的标尺标记（与 `vscrollbar_overlay` 同一条
    /// 函数：仅 OVERVIEW_RULER 开启且 find 激活才产；当前命中 accent、其余 fg_muted）。
    pub fn test_overview_markers(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Vec<ui::scrollbar::ScrollbarMarker> {
        self.overview_markers(cx)
    }

    /// 测试用：全文命中行列表（升序去重）。
    pub fn test_find_hit_lines(&self) -> Vec<usize> {
        self.find_hit_lines()
    }

    /// 测试用：清空折叠候选与括号配对/字符（验证后台刷新会重新落地）。
    pub fn test_clear_fold_brackets(&mut self) {
        self.fold_candidates.clear();
        self.bracket_pairs.clear();
        self.bracket_char_depths.clear();
        // 括号字符覆色输入变化（不涉及缓冲版本）→ 括号样式修订 +1。
        self.bracket_style_rev = self.bracket_style_rev.wrapping_add(1);
        self.rebuild_sticky_headers();
    }

    /// 测试用：括号标尺在当前视口的竖线段 `(x, y_rel, h)`（文本区本地坐标）。
    /// `mode` = [`BracketGuidesMode`]（Active = 仅活动括对；All = 全部括对）。
    pub fn test_bracket_guide_segments(
        &self,
        top_vis: usize,
        off: f32,
        lh: f32,
        sf: f32,
        harea_w: f32,
        view_h: f32,
        mode: BracketGuidesMode,
    ) -> Vec<(f32, f32, f32)> {
        self.bracket_guide_segments(top_vis, off, lh, sf, harea_w, view_h, mode)
    }

    /// 测试用：缩进引导线在当前视口的竖线段 `(x, y_rel, h)`（§8 视觉主源）。
    pub fn test_indent_guide_segments(
        &self,
        top_vis: usize,
        off: f32,
        lh: f32,
        sf: f32,
        harea_w: f32,
        view_h: f32,
    ) -> Vec<(f32, f32, f32)> {
        self.indentation_guide_segments(top_vis, off, lh, sf, harea_w, view_h)
    }

    /// 测试用：缩进引导线带 active 高亮位的竖线段 `(x, y_rel, h, is_active)`。
    /// `active` = Option<(active_col, 块区间可视开行, 块区间可视闭行, 光标可视行)>
    /// （§8.3：active 列在块区间内含光标可视行的连续段整段点亮）。无 bracket 让位。
    pub fn test_indent_guide_segments_flagged(
        &self,
        top_vis: usize,
        off: f32,
        lh: f32,
        sf: f32,
        harea_w: f32,
        view_h: f32,
        active: Option<(usize, usize, usize, usize)>,
    ) -> Vec<(f32, f32, f32, bool)> {
        self.indentation_guide_segments_flagged(top_vis, off, lh, sf, harea_w, view_h, active, &[])
    }

    /// 测试用：缩进引导线带 active + bracket 让位表 `suppress: &[(可视行, 引导列)]`
    /// （括对行不点亮 active、括对引导列不画灰线；见 `bracket_guide_suppress`）。
    pub fn test_indent_guide_segments_flagged_suppressed(
        &self,
        top_vis: usize,
        off: f32,
        lh: f32,
        sf: f32,
        harea_w: f32,
        view_h: f32,
        active: Option<(usize, usize, usize, usize)>,
        suppress: &[(usize, usize)],
    ) -> Vec<(f32, f32, f32, bool)> {
        self.indentation_guide_segments_flagged(
            top_vis, off, lh, sf, harea_w, view_h, active, suppress,
        )
    }

    /// 测试用：可视窗口括号（按模式）→ 缩进让位表 `(可视行, 引导列)`（C3，见
    /// `bracket_guide_suppress`；渲染 overlay 与缩进段化同源）。`mode` = [`BracketGuidesMode`]。
    pub fn test_bracket_guide_suppress(
        &self,
        top_vis: usize,
        view_h: f32,
        lh: f32,
        mode: BracketGuidesMode,
    ) -> Vec<(usize, usize)> {
        self.bracket_guide_suppress(top_vis, view_h, lh, mode)
    }

    /// 测试用：直接设横向滚动（格），供 hscroll 平移/裁剪断言（生产同一条
    /// `set_hscroll` → `hscroll_px()` 路径）。
    pub fn test_set_hscroll(&mut self, cols: usize) {
        self.set_hscroll(cols);
    }

    /// 测试用：`line` 是否起始一个可折叠候选/激活折叠（gutter 指示器口径）。
    pub fn test_has_fold_or_candidate(&self, line: usize) -> bool {
        self.has_fold_or_candidate(line)
    }

    /// 测试用：`line` 行的折叠箭头状态（与渲染同口径的单一权威，见 [`Self::fold_arrow_state`]）。
    pub fn test_fold_arrow_state(&self, line: usize) -> Option<bool> {
        self.fold_arrow_state(line)
    }

    /// 测试用：编辑器行底色快照 `(sel_bg, fold_bg, active_line_bg)`（`refresh_metrics`
    /// 里直读的三个 `colors.editor_*` token，锁「折叠/光标行比选区更贴背景」的回归）。
    pub fn test_sel_and_fold_bg(&self) -> (Hsla, Hsla, Hsla) {
        (self.sel_bg, self.fold_bg, self.active_line_bg)
    }

    /// 测试用：光标行折叠切换（gutter 点击同路径）。
    pub fn test_toggle_fold_at(&mut self, line: usize) {
        self.toggle_fold_at(line);
    }

    /// 测试用：缩进启发式块的结束行（开区间）。
    pub fn test_fold_block_end(&self, start: usize) -> Option<usize> {
        self.fold_block_end(start)
    }

    /// 测试用：垂直标尺第 `col` 列在当前横向滚动下的本地 x（px；不可见为 `None`）。
    pub fn test_ruler_x(&self, col: usize, avail_w: f32) -> Option<f32> {
        self.ruler_screen_x(col, avail_w)
    }

    /// 测试用：`row` 行内 `byte_col`（行内字节列）字符边界在文本本地的 x（px）。
    /// 与渲染/命中测试共用 `row_x_for_byte`（Normal = 整行 `row_layout`；Long/Extreme =
    /// `RowCumWidths` 前缀宽索引，不整行 shape），可用来构造"点到真实字符边界"的鼠标事件。
    pub fn test_char_boundary_x(&self, window: &mut Window, row: usize, byte_col: usize) -> f32 {
        let byte_col = byte_col.min(self.buffer.line_len(row));
        self.row_x_for_byte(window, row, byte_col).unwrap_or(0.)
    }

    /// 测试用：走生产 `row_x_for_byte`（Long/Extreme 行不整行 shape/不物化字符串）。
    #[cfg(test)]
    pub(crate) fn test_row_x_for_byte(
        &self,
        window: &mut Window,
        row: usize,
        byte_col: usize,
    ) -> Option<f32> {
        self.row_x_for_byte(window, row, byte_col)
    }

    /// 测试用：走生产 `row_closest_index_for_x`（Long/Extreme 行只 shape 局部窗口）。
    #[cfg(test)]
    pub(crate) fn test_row_closest_index_for_x(
        &self,
        window: &mut Window,
        row: usize,
        x_px: f32,
    ) -> Option<usize> {
        self.row_closest_index_for_x(window, row, x_px)
    }

    /// 测试探针：宽索引缓存 `(构建次数, 条目数)`（验证 byte_col==0 快路径不建索引）。
    #[cfg(test)]
    pub(crate) fn test_row_width_cache_stats(&self) -> (usize, usize) {
        self.row_width_cache.stats()
    }

    /// 测试探针：宽索引缓存当前累计堆字节数（全局字节预算观测）。
    #[cfg(test)]
    pub(crate) fn test_row_width_cache_bytes(&self) -> usize {
        self.row_width_cache.cached_bytes()
    }

    /// 测试用：走生产 `row_total_width`（Long/Extreme 惰性建宽索引，供行级修订复用断言）。
    #[cfg(test)]
    pub(crate) fn test_row_total_width(
        &self,
        window: &mut Window,
        row: usize,
    ) -> Option<f32> {
        self.row_total_width(window, row)
    }

    /// 测试探针：Long/Extreme 行整行 `row_layout` 请求次数（应恒 0）。
    #[cfg(test)]
    pub(crate) fn test_long_row_layout_requests(&self) -> usize {
        self.long_row_layout_requests.get()
    }

    /// 测试用：当前横向滚动像素（断言横向滚动确实把内容推走了）。
    pub fn test_hscroll_px(&self) -> f32 {
        self.hscroll_px()
    }

    /// 测试用：**本次 render 捕获**的横向滚动列数（`sync_render_state` 从 `h_handle.offset()`
    /// 回读；行文本起点随它）。与 `test_hscroll_px`（读句柄实时值）不同——本值反映「编辑器
    /// 最近一次以哪种偏移渲染」，用于断言拖动中内容是否实时跟随（句柄已更新 ≠ 画面已重绘）。
    pub fn test_hscroll_cols(&self) -> usize {
        self.hscroll_cols
    }

    /// 测试用：当前横向内容宽度（px）。断言行宽估算不低估真实字形宽 → 不折行。
    pub fn test_content_w_px(&self) -> f32 {
        self.content_w_px
    }

    /// 测试用：元素布局包围盒（`EditorElement::prepaint` 回写；未就绪 = 默认 0 大小）。
    pub fn test_element_bounds(&self) -> Bounds<Pixels> {
        self.element_bounds
    }

    /// 测试用：横向滚动容器最大可滚量（px）——底部横向滚动条量程的依据。
    pub fn test_hscroll_max_px(&self) -> f32 {
        self.h_handle.max_offset().x.as_f32()
    }

    /// 测试用：当前可视格（宽度单位）数。
    pub fn test_visible_chars(&self) -> usize {
        self.visible_chars
    }

    /// 测试用：光标所在宽度单位列（与横向 reveal 相同口径）。
    pub fn test_caret_units(&self) -> usize {
        self.buffer
            .unit_column(self.selection.head().min(self.buffer.len()))
    }

    /// 测试探针（`cfg(test)`）：当前光标焦点态 `caret.focused`（失焦 = 光标停闪）。
    /// 仅供 `tests/focus_caret.rs` 红测断言「find 输入框持焦时编辑区应停闪」使用。
    #[cfg(test)]
    pub(crate) fn test_caret_focused(&self) -> bool {
        self.caret.focused
    }

    /// 测试用：逻辑行 `row` 在当前横滚/可视宽下走**生产同一条**超长行窗口化路径
    /// （`render::long_line_window`，真实字体 `layout_width`）的截取结果
    /// `(行内字节区间, 左偏移 px)`；短行/未超窗/空行 → `None`（整行直送）。
    /// 供「超长行产出文本 ≈ 可视窗口（远小于整行）」的效果断言与横滚更新断言。
    #[cfg(test)]
    pub(crate) fn test_row_window_slice(
        &self,
        window: &mut Window,
        row: usize,
    ) -> Option<(Range<usize>, f32)> {
        if row >= self.buffer.line_count() {
            return None;
        }
        let text = self.buffer.line_text(row);
        let harea_w =
            (self.element_bounds.size.width.as_f32() - self.gutter_width_px.as_f32()).max(0.);
        let char_width = self.char_width.as_f32().max(1.);
        render::long_line_window(
            text.as_ref(),
            self.hscroll_px(),
            harea_w,
            char_width,
            &self.mono,
            self.font_size,
            None,
            window,
        )
        .map(|w| (w.bytes, w.offset_px))
    }

    /// 测试用：直接注入同词高亮钉（`word` 文本按 `focus` 区间从 buffer 现切——与生产
    /// `on_mouse_down` 的 `set_word_hl` 同口径，绕开鼠标/渲染路径，供交互语义直测）。
    #[cfg(test)]
    pub(crate) fn test_set_word_hl(&mut self, mode: WordHlMode, focus: Range<usize>) {
        self.set_word_hl(mode, focus);
    }

    /// 测试用：`row` 行（逻辑行）内该词的**全部整词 run**（行内相对字节）——直接暴露
    /// 可见逻辑行即时扫的核心（与渲染 `row_word_layers` 同一个现扫函数），供探针测
    /// 「单行扫毫秒级 + 行级 memo 命中态」而不必经整窗 build_rows。
    #[cfg(test)]
    pub(crate) fn test_word_hl_line_runs(&mut self, row: usize) -> Vec<Range<usize>> {
        let Some(wh) = self.word_hl.as_ref() else {
            return Vec::new();
        };
        let key = self.buffer.line_key(row);
        if let Some(m) = wh.line_matches.get(&key) {
            return m.as_ref().clone();
        }
        let line_text = self.buffer.line_text(row);
        let runs = rows::scan_line_word_runs(line_text.as_ref(), wh.word.as_ref());
        // 只读探针不计 memo：不写回（避免污染渲染计数；需要命中态走渲染通道的
        // `test_word_hl_memo_hits`）。
        runs
    }

    /// 测试用：行级即时扫 memo 的**命中**计数（`row_word_layers` 每命中一次 +1），供
    /// 探针断言「同 pin 内滚动帧命中行复用、重扫只在换版本/换 pin 后」。
    #[cfg(test)]
    pub(crate) fn test_word_hl_memo_hits(&self) -> u64 {
        self.word_hl_memo_hits.get()
    }

    /// 测试用：当前 pin 的聚焦词范围（供「换 pin / 清 pin」断言聚焦目标变化）。
    #[cfg(test)]
    pub(crate) fn test_word_hl_focus(&self) -> Option<Range<usize>> {
        self.word_hl.as_ref().map(|w| w.focus.clone())
    }

    /// 测试用：当前钉的模式（断言单击=Single / 双击=Double 语义接线）。`None` = 未钉。
    #[cfg(test)]
    pub(crate) fn test_word_hl_mode(&self) -> Option<WordHlMode> {
        self.word_hl.as_ref().map(|w| w.mode)
    }
}
