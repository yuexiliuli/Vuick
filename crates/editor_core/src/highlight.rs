//! 窗口式语法高亮：只对「可见行窗口（+前瞻回看）」跑 syntect 解析，并**增量缓存**。
//!
//! 设计吸收 **gpui-component/element.rs 的窗口式高亮**、本仓库 `src/syntax` 的
//! `WindowCache`，与 `markdown/wysiwyg` 的 `shape_rows`「只重排被编辑块」约定：
//! 解析量大但限定在可见窗口，滚动复用、编辑只重解析受影响邻域——
//! 大文档 `.rs` 逐键把整窗（~108 行过扫）重跑 syntect 就是 ~127ms/键卡顿的主因。
//!
//! 增量模型（syntect `ParseState` 实现 `Clone`，即官方文档指明的缓存机制）：
//! - 缓存**已解析窗口** `[base, base + lines.len())`：逐行样式 + 每行解析状态保存点
//!   （`saves[i]` = 解析完 `base+i` 行后的状态）。
//! - **命中**：请求窗口落在缓存内直接子切片返回（滚动零解析）。
//! - **向下扩展**（滚动下移）：从最后保存点续解析，只付新暴露行。
//! - **编辑增量**：`set_dirty((min_row, tail_new, delta))` 登记最近编辑；下次版本变更
//!   从 `min_row - lookback` 恢复保存点重解析，并在「已越过编辑新跨（r+1 ≥ tail_new）
//!   且本行样式 + 解析状态与旧缓存位移对应行一致」处提前终止——确定性地证明下方未变
//!   （同解析器 + 相同后续行 → 输出逐行确定），把逐键的重解析从整窗降为
//!   `lookback + 编辑跨` 量级（典型打字 ~几行）。
//!
//! 收敛判据是**充分且必要安全**的：仅在 `r+1 ≥ tail_new`（编辑新文本跨已全部重解析、
//! 下方全是内容未变的「尾部」行）时允许提前退出；未达标前任何样式巧合命中都不会
//! 早退，避免把编辑区间内的新行错当成未变而漏掉。`base` 之下、滚动上移等无法
//! 增量的情况原本回落到整段重解析（与旧实现一致，只影响该路径的代价、不影响正确性）。
//!
//! ![回跳快照层] 在上述「单一主窗口 + savepoints」之上再加一层**有界 LRU 快照缓存**：
//! 主窗口每次被丢弃/收缩（容量前移 drain、整段重锚）前，先把整窗镜像（`base` + `lines`
//! + `saves` + 版本 + 文档 id + 明暗）沉降为快照；回跳/回看（`lo < base`）时若命中最近
//!
//! 解析过的区域快照，直接从其中**半程续栈**（快照覆盖到请求窗底 → 整窗复用，零 syntect；
//! 只覆盖一半 → 从快照最后保存点续解析，只付超出部分）重建主窗口，不再从空 `ParseState`
//! 整段重解析——「打开→下滚→回看→再下滚」的典型往返不再整窗重解析。快照语义与主窗口
//! 同款（`saves.len() == lines.len()` 不变量同样成立），只做「与主窗口同版本相同的解析」；
//! 编辑/换 Buffer/切明暗 → 全部快照失效；任何不确定一律保守回落到整段重解析（宁慢勿错）。
//!
//! 与上层解耦：产出是**与主题无关的语义名**再映射为 gpui `Hsla`（GitHub 明/暗两套
//! 内嵌色板），不依赖 gpui-component 的 `HighlightTheme`。

use std::{
    collections::HashMap,
    ops::Range,
};

use gpui::Hsla;
use syntect::parsing::{ParseState, Scope, ScopeStackOp, SyntaxReference};

// 高亮单真值：SyntaxSet/find_syntax/semantic_name/GitHubTheme 全部消费 syntax crate，
// 编辑器不再内嵌重复实现（此前同 scope 配色数值漂移，如 comment 浅色 0x6e7781 vs 0x6a737d）。
use syntax::{SemanticStyleResolver, find_syntax, github_theme_cached, semantic_name_cached, syntax_set};

use crate::editor::buffer::Buffer;
use crate::line_stats::{LineClass, LinePolicy};

/// 单帧**同步**逐行扩展（`extend_down`）的行数预算（**160 行**，≈ 1.5× 典型视口行数）：
/// 滚动缺口（目标窗口底 − 缓存上界 + 1）不超过此值时允许 UI 线程同步逐行续解析——
/// 滚轮/惯性/拖动滚动条微跳（每帧几~上百行）保持即时上色、作用域栈完整；超过预算
/// （中速拖动/惯性滚，缺口 200-900 行）改走 [`Self::pending`] 延后 + settle
/// **有界重锚**（`full_reparse`，O(窗口+回看)≈一屏）：拖动帧只付空样式渲染（帧廉价、
/// 0 syntect），余量交 settle 补齐，不再每帧把整个缺口逐行重跑。**注意**：首屏（缓存为空）
/// 不走此延后路径（见 [`Self::accept_deferred`] / 分片补色）。
const EXTEND_SYNC_BUDGET_ROWS: usize = 160;
/// 单帧同步向下扩展的**解析字节预算**（128 KiB；与行数预算同时生效，二者任一超限即延后）。
/// 只统计可进入 syntect 的行字节：Extreme opaque 行计 0（规则见 [`LinePolicy`]）——否则
/// 「少行 + 巨型行」窗口（如若干 260k/214k 行）会按行数放行同步扩展，在 UI 线程整行
/// 解析巨型行。与 `EXTEND_SYNC_BUDGET_ROWS` 共用「超出即 pending + settle」语义。
const EXTEND_SYNC_BUDGET_BYTES: usize = 128 * 1024;

/// **编辑增量**单帧同步预算（独立于滚动预算）：普通视口编辑（`hl_dirty` 在途、
/// 缓存仍覆盖请求窗）必须保持 Quick 增量语义——`edit_incremental_within_budget`
/// 与 `reparse_after_edit` 共用此门，160 行/128KiB 上限（超出仍安全回落整窗重锚）。
const EDIT_SYNC_BUDGET_ROWS: usize = 160;
/// 编辑增量单帧同步的解析字节预算（与 `EDIT_SYNC_BUDGET_ROWS` 同时生效）。
const EDIT_SYNC_BUDGET_BYTES: usize = 128 * 1024;

/// 顶部过扫「前缀收敛/前插」路径的单帧预算（独立于整窗总预算）：预算对象是
/// 实际解析范围 `[new_base, base]`（回看 + 小缺口 + 边界收敛行），不把窗口底部
/// 过扫 `hi` 算进来——否则普通 3 屏窗口（~nrows+lookback 前缀）上滚小缺口会恒超
/// 总范围预算而被误拒（常见 `BudgetDenied` 死锁）。256 行 = 回看 16 + 缺口/边界余量，
/// 字节仍受 64KiB 限制。失配后是否允许整窗重锚另由总范围 `[new_base, hi]` 的
/// `EXTEND_SYNC_BUDGET_*` 双门决定。
const TOP_FILL_PREFIX_BUDGET_ROWS: usize = 256;
/// 顶部过扫前缀路径的解析字节预算（64 KiB，与 `TOP_FILL_PREFIX_BUDGET_ROWS` 同时生效）。
const TOP_FILL_PREFIX_BUDGET_BYTES: usize = 64 * 1024;

/// 首屏「空缓存」拆分的窗口行数门限：有语法文档首窗逻辑行 ≤ 此值时仍**同步整窗上色**
/// （小文档/小视口，解析快，首屏即全彩）；超过此值（大视口或大文档，debug ~1.5ms/行 →
/// 整窗几百 ms 冻结）改走延后**分片补色**（`syntect_fill_deferred` 逐帧按预算补）——首帧先出
/// 纯文本、颜色逐帧从可见顶往下补，根除「打开大 .rs 先空白/被冻结几百 ms」。txt 无语法
/// 恒同步（填空==0ms），不受影响。
const HL_OPEN_FIRST_SYNC_MAX_ROWS: usize = 48;
/// 首屏同步整窗上色的**解析字节预算**（64 KiB，与行数门限同时生效）：首个窗口行数再少，
/// 只要可解析行字节合计超此值（例如小行数窗口里混入 Long 行）也不得在 UI 线程同步整窗
/// 解析，改写 `deferred_first` 走分片补色。Extreme opaque 行计 0 字节（不解析，可廉价覆盖）。
const HL_OPEN_FIRST_SYNC_MAX_BYTES: usize = 64 * 1024;
/// 首帧「预热 160 行」的**文档行数上限**：仅小文档（≤此值）首帧空缓存整窗解析时做预热
/// （促进打开后首次下滚平滑）；大文档走分片补色，预热会一次性多解析 160 行（~240ms）
/// 把首帧又冻结回白屏，故不做。
const HL_OPEN_FIRST_SYNC_WARM_MAX_DOC: usize = 5_000;

/// 回跳快照缓存预算（取舍）：`HL_SNAPSHOT_CAP` = 最多保留的快照份数；
/// `HL_SNAPSHOT_MAX_ROWS` = 单份快照的行数上限。
///
/// 快照 = 历史解析窗口的完整镜像（base + lines + saves + 版本 + 文档 id + 明暗），
/// 供「回跳/回看」半程续栈——主窗口被 drain / 重锚前沉降，回跳命中快照即可从保存点续栈
/// 或整窗复用，不再从空 `ParseState` 整段重解析。**单窗口仍是主线**：快照只是回跳优化层，
/// 不取代主缓存的命中/`extend_down`/编辑增量路径（滚动前进热路径零快照开销）。
///
/// CAP 取 4（连带行数上限）：滚轮/回跳通常只回最近 1-2 个窗口，4 个已覆盖「打开→下滚→
/// 回看→再下滚」的典型往返，又不吞内存；行数上限兜底超大窗口（窗口 2k+ 行时单份快照即
/// 超预算 → 拒绝快照，保守回落既有整窗重解析，宁慢勿错）。每次存快照 O(窗口) 复制，只在
/// 「即将离开保护区」（drain / 重锚）时做，不随滚动频率放大。
const HL_SNAPSHOT_CAP: usize = 4;
/// 单份快照最大行数（见 [`HL_SNAPSHOT_CAP`] 的取舍注释）。
const HL_SNAPSHOT_MAX_ROWS: usize = 2048;

/// 测试探针：进程级共享语法集引用（供基准校准直接测纯 syntect parse 成本）。
/// 单一真值在 syntax crate（`syntax::syntax_set`）。
/// 可见性：`editor`（视图层）的 `tests/logic.rs` 跨 crate 引用（依赖方测试构建里本
/// crate 以普通依赖编译、cfg(test) 关闭），按「测试支撑 doc(hidden) pub」暴露。
#[doc(hidden)]
pub fn syntax_set_ref() -> &'static syntect::parsing::SyntaxSet {
    syntax_set()
}

/// 行的长行分级（集中走 [`LinePolicy`]，消费方不散写阈值）。
fn line_class_of_row(buffer: &Buffer, row: usize) -> LineClass {
    LinePolicy::class_of(buffer.line_len(row))
}

/// 该行是否为 syntect opaque（Extreme）：不进入 syntect 解析，产出空样式并构成
/// 解析状态屏障（见 [`Highlighter`] 各顺序解析循环）。
fn row_is_opaque(buffer: &Buffer, row: usize) -> bool {
    !LinePolicy::can_parse_syntect(line_class_of_row(buffer, row))
}

/// 统计 `[lo, hi]` 内「可进入 syntect 解析」的行字节总数（Extreme opaque 行计 0）。
/// **双上限**：`bytes > cap` 或已扫描行数达到 `max_rows` 即提前停止——防止空白/1 字节
/// 行让预算统计本身遍历 100k+ 行（调用方须另行按行数门限判定跨度超预算，见
/// [`accept_deferred`]/[`prepare_window`] 的「先判 gap_rows 再算字节」）。
/// 返回值仅保证：在扫描上限内累计的可解析字节数（超过 `cap` 时 > `cap`）。
fn parse_bytes_in_window(
    buffer: &Buffer,
    lo: usize,
    hi: usize,
    cap: usize,
    max_rows: usize,
) -> usize {
    if lo > hi || buffer.line_count() == 0 || max_rows == 0 {
        return 0;
    }
    let last = buffer.line_count() - 1;
    if lo > last {
        return 0;
    }
    let hi = hi.min(last);
    let mut bytes = 0usize;
    let mut scanned_rows = 0usize;
    for row in lo..=hi {
        if scanned_rows >= max_rows {
            break;
        }
        scanned_rows += 1;
        let len = buffer.line_len(row);
        if !LinePolicy::is_extreme(len) {
            bytes = bytes.saturating_add(len);
            if bytes > cap {
                break;
            }
        }
    }
    bytes
}

/// 语义名 → 配色（单源：syntax crate 的 `GitHubTheme`，编辑器只取颜色分量——产出的段
/// 只有颜色，无斜体/加粗）。未设色（`variable`/`punctuation` 等）→ `None` → 沿用外层
/// 文字色，与 syntax 语义一致。
fn name_color(name: &str, dark: bool) -> Option<Hsla> {
    github_theme_cached(dark).style(name).and_then(|s| s.color)
}

/// 历史解析窗口快照：主窗口被丢弃/重锚前的一帧完整镜像（逐行样式 + 每行解析状态保存点）。
/// 语义与主缓存同款：`saves[i]` = 解析完 `base + i` 行后的状态，`saves.len() == lines.len()`
/// 不变量同样成立。`doc_id`/`version`/`dark` 记录建立时上下文，命中三要素都要对得上
/// （换文档/编辑换版本/切明暗 → 快照不得复用，宁慢勿错）。
struct HighlightSnapshot {
    /// 所属文档 id（与 Buffer::id 对照，杜绝「换 Buffer 后 version 归零」命中上一份文档）。
    doc_id: u64,
    /// 建立时的 buffer 版本（编辑 → 版本跳变 → 该快照整体过期）。
    version: u64,
    /// 解析窗口锚点（逻辑行，`lines[0]` = 第 `base` 行）。
    base: usize,
    /// 建立时的明暗色板（快照存的 `Hsla` 依赖 `dark`，切明暗后不得复用）。
    dark: bool,
    /// 逐行样式（相对每行文本字节）。
    lines: Vec<Vec<(Range<usize>, Hsla)>>,
    /// 每行解析状态保存点（`saves[i]` = 解析完 `base + i` 行后的状态）。
    saves: Vec<ParseState>,
    /// 逐行样式修订戳镜像（与 `lines` 同步）：Sticky 等只读复用方据此与正文
    /// `StyleLineStore` 共享同一行样式键（不触发 take/解析/epoch）。
    revs: Vec<u64>,
    /// LRU 最近使用钟（淘汰序，cap 小 → 线性扫够用）。
    last_seen: u32,
}

/// 只读行样式复用的来源（[`Highlighter::cached_row_for_reuse`]）：主缓存优先，
/// 其次历史 LRU 快照；两者都覆盖不到才由调用方回落临时解析。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedRowOrigin {
    Main,
    Snapshot,
}

/// 可见行窗口延后判定结果（[`Highlighter::accept_deferred_with_visible`]）：
/// - `Quick`：请求窗可走命中/小扩展快路径（`highlight_window` 安全）；
/// - `Partial(covered_lo)`：`[lo, covered_lo)` 为顶部过扫缺口（未在缓存），
///   `[covered_lo, hi]` 已完整覆盖且**可见行全在其中** —— 或仅窗口底部相对缓存尾
///   有小缺口 `small_bottom_gap`（行数/字节 ≤ `EXTEND_SYNC_BUDGET_*`）：前缀
///   `[covered_lo, cached_end]` 已覆盖，`[cached_end+1, hi]` 由 view 的 Partial 分支
///   调用 `highlight_window` 同步 extend 补齐后再完整覆盖 → 允许只渲染已覆盖子区间，
///   缺口以 `None` 表示并延后在有界预算内补，不得触发整窗重锚；
/// - `Deferred`：可见行也未被覆盖 / 大缺口滚动中，沿用 `pending` 延后重锚。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisibleAccept {
    Quick,
    Partial(usize),
    Deferred,
}

/// 顶部过扫有界补齐结果（[`Highlighter::fill_top_overscan_bounded_outcome`]）：
/// - `Covered`：请求窗本已完整覆盖且缓存有效/非陈旧（未改缓存）；陈旧状态
///   （`force_full`/dirty/版本或文档不符/行长度不变量失配）一律返回 `NotApplicable`
///   而非 `Covered`；
/// - `Filled`：本次补齐成功（前插缺口或上下文失配后有界重锚，可能修改主缓存）；
/// - `BudgetDenied`：总范围 `[lo-lookback, hi]` 行数或解析字节超单帧预算——**未解析、
///   未改任何缓存**（调用方记录 no-retry，窗口/版本变化后再试，禁止无限 RAF）；
/// - `NotApplicable`：状态不符（含陈旧缓存）/不是顶部缺口等，未改任何缓存。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopFillOutcome {
    Covered,
    Filled,
    BudgetDenied,
    NotApplicable,
}

/// 高亮器：持有语言语法 + 「增量解析缓存」。
pub struct Highlighter {
    syntax: Option<&'static SyntaxReference>,
    dark: bool,
    /// 缓存解析起点（逻辑行，含回看前缀）；`lines[0]` = 第 `base` 行。
    base: usize,
    /// 逐行样式（相对每行文本字节）。
    lines: Vec<Vec<(Range<usize>, Hsla)>>,
    /// 每行的 syntect 解析状态保存点（`saves[i]` = 解析完 `base + i` 行后的状态）。
    saves: Vec<ParseState>,
    /// 逐行样式修订戳（与 `lines` 逐行同步）：视图层按「行键 + 行样式修订」复用不可变
    /// 行样式，只有样式内容真正变化/重建的行才换新修订；未受影响行跨编辑/分片补色保持
    /// 同一修订 → 复用（行级失效而非全局整窗失效）。
    line_revs: Vec<u64>,
    /// 全局样式修订号：任何可能改变缓存行样式内容的操作（invalidate / set_language /
    /// set_dark / 整段重解析 / 延伸 / 编辑重解析 / 快照恢复 / 清空）都 +1，作为视图层
    /// 「样式内容可能已变」的可靠信号（独立于 `buffer.version`——延迟补色等样式输入
    /// 变化不推进 buffer 版本）。
    style_epoch: u64,
    /// 下一个行级样式修订号（单调递增，不复用）。
    next_line_rev: u64,
    /// 缓存建立时的 `buffer.version`；版本变 = 有编辑。
    gated_version: u64,
    /// 缓存建立时的文档 id（与 `gated_version` 一起判别「是否同一份文档」：换 Buffer 后
    /// version 可能归零，`gated_version` 撞车不能当作命中，须 `gated_id` 也一致——见
    /// [`Buffer::id`] 与 `invalidate` 的 version-0 冲突回归）。
    gated_id: u64,
    /// 回跳快照 LRU（见 [`HighlightSnapshot`] / [`HL_SNAPSHOT_CAP`]）：主窗口被 drain/重锚
    /// 前沉降当前窗口，回跳命中快照即半程续栈重建主窗口，不再从空 `ParseState` 整段重解析。
    snapshots: Vec<HighlightSnapshot>,
    /// 快照 LRU 访问钟（`HighlightSnapshot::last_seen`，淘汰最久未用）。
    snapshot_clock: u32,
    /// per-scope 语义名缓存（`syntax::semantic_name_cached`）：同一 `Scope` 跨行/跨段
    /// 复用，避免 `parse_line` 每段都 `scope.build_string()` 字符串化（顺带收益）。
    semantic_names: HashMap<Scope, Option<&'static str>>,
    /// 待消费的「最近编辑」登记（由 `set_dirty` 写入，仅消费一次）：
    /// `(min_row, tail_new, delta)` —— `min_row` 编辑前最小受影响逻辑行；
    /// `tail_new` 编辑后在**当前坐标**下首个内容未变的「尾部」行
    /// （= `min_row + 新文本行数`）；`delta` 净行增量（新行数 − 被删行数）。
    dirty: Option<(usize, usize, i64)>,
    /// 本次「空缓存首窗被延后分片补色」标记（`accept_deferred` 对大语法文档置位）：
    /// 该空缓存首帧的 `full_reparse` 必须**跳过 160 行预热**，否则分片补色的首切片
    /// 又一次性同步解析 96+ 行（~150ms）把「先出纯文本」打回「一帧冻结」。建缓存后清除。
    deferred_first: bool,
    /// 语言/色板切换强制整窗重解析（跳过增量路径）。
    force_full: bool,
    /// 滚动（拖拽/快滚）期间被延后的高亮窗口 `(lo, hi, lookback)`：缺口超过单帧同步预算
    /// （中速拖动/惯性滚 100-900 行到暴跳）时，若每帧同步 `extend_down` 逐行扫整个缺口
    /// （DEBUG 下 syntect ~百 ms/帧）或 `full_reparse`，会把帧率压到个位数，滑块/内容
    /// 跟不紧鼠标。先登记 pending、本帧用空样式渲染（帧廉价），滚动停住（相邻帧窗口
    /// 一致）再由 `settle_pending` 补一次有界重锚（O(窗口+回看)≈一屏）。
    pending: Option<(usize, usize, usize)>,
    /// 测试探针（常编译，供 `editor` 视图层测试跨 crate 读取）：本实例 `full_reparse`
    /// （整段重解析建缓存）被调次数。P1a 渐进打开回归用它断言「追加块完全落在解析窗口
    /// 之下时不再每块整段重解析」。放实例上（而非全局静态）：cargo 并行跑测试时全局
    /// 计数会被其它测试污染。拆 crate 后依赖方测试构建里本 crate cfg(test) 关闭 →
    /// 三个探针字段与访问方法改常编译（见下）。
    test_reparse_count: usize,
    /// 测试探针（常编译）：置 `true` 强行关闭「纯尾追加门控」得到旧行为基线
    /// （before/after 对比用；生产恒 `false`）。
    test_append_gate_disabled: bool,
    /// 测试探针（常编译）：回跳「命中快照半程续栈」累计次数（恢复自快照而非整段
    /// 重解析；「回跳命中快照次数 vs 整窗重解析次数」对比用）。
    test_snapshot_hit_count: usize,
    /// 测试探针（常编译）：真正调用 syntect `ParseState::parse_line` 的次数（Extreme
    /// opaque 行被跳过时不计）。用于断言「巨型行窗口同步路径不触发 syntect 解析」。
    test_syntect_parse_count: usize,
}

impl Highlighter {
    pub fn new() -> Self {
        Self {
            syntax: None,
            dark: false,
            base: 0,
            lines: Vec::new(),
            saves: Vec::new(),
            line_revs: Vec::new(),
            style_epoch: 0,
            next_line_rev: 1,
            gated_version: 0,
            gated_id: 0,
            snapshots: Vec::new(),
            snapshot_clock: 0,
            semantic_names: HashMap::new(),
            dirty: None,
            deferred_first: false,
            force_full: true,
            pending: None,
            test_reparse_count: 0,
            test_append_gate_disabled: false,
            test_snapshot_hit_count: 0,
            test_syntect_parse_count: 0,
        }
    }

    // ---------------------------------------------------------------------
    // 测试探针（常编译 + doc(hidden) pub）：以下方法供 `editor`（视图层）的
    // `tests/logic.rs` 跨 crate 读取；依赖方测试构建里本 crate 以普通依赖编译
    // （cfg(test) 关闭），故去掉 cfg(test)、按「测试支撑 doc(hidden) pub」暴露。
    // ---------------------------------------------------------------------

    /// 测试探针：关闭/恢复「纯尾追加门控」（before/after 对比；生产恒关闭生效）。
    #[doc(hidden)]
    pub fn set_test_append_gate_disabled(&mut self, v: bool) {
        self.test_append_gate_disabled = v;
    }

    /// 测试探针：本实例 `full_reparse` 累计次数。
    #[doc(hidden)]
    pub fn test_reparse_count(&self) -> usize {
        self.test_reparse_count
    }

    /// 测试探针：本实例真正调用 syntect `parse_line` 的累计次数（opaque 跳过不计）。
    #[doc(hidden)]
    pub fn test_syntect_parse_count(&self) -> usize {
        self.test_syntect_parse_count
    }

    /// 测试探针：回跳「命中快照半程续栈」累计次数（与 [`Self::test_reparse_count`] 对照：
    /// 回看命中快照 → 本计数 +1 而整段重解析计数不动）。
    #[doc(hidden)]
    pub fn test_snapshot_hit_count(&self) -> usize {
        self.test_snapshot_hit_count
    }

    /// 测试探针：当前缓存行数（自 `base` 起）；用于断言首屏预热**有界**（非全档 parse）。
    #[doc(hidden)]
    pub fn test_cache_len(&self) -> usize {
        self.lines.len()
    }

    /// 测试探针：当前解析状态保存点数（`lines`/`saves` 必须逐行同步，见
    /// `full_reparse` 无语法分支与 `prepare_window` 容量收缩的防御断言）。
    #[doc(hidden)]
    pub fn test_saves_len(&self) -> usize {
        self.saves.len()
    }

    /// 测试探针：逻辑行 `logical` 当前是否已在缓存里且带真颜色段（返回样式段数）。
    /// 分片补色回归用它断言「可见区顶部若干行已有非空颜色」——缓存里有段 = 该行
    /// 本帧被真正解析过（`0` = 未入缓存 / 空样式占位）。`editor` 视图层 `rows.rs`
    /// 的 `test_hl_row_runs`（其测试探针）也经此读取。
    #[doc(hidden)]
    pub fn test_row_runs(&self, logical: usize) -> usize {
        if self.lines.is_empty() || logical < self.base {
            return 0;
        }
        self.lines
            .get(logical - self.base)
            .map(|runs| runs.len())
            .unwrap_or(0)
    }

    /// 样式修订号：任何可能改变缓存行样式内容的操作都会递增（独立于 buffer 版本，
    /// 延迟补色/主题/语言等样式输入变化同样推进）。
    pub fn style_epoch(&self) -> u64 {
        self.style_epoch
    }

    /// 逻辑行 `logical` 的行级样式修订戳（`None` = 该行当前不在缓存内）。
    /// 视图层不可变行样式存储以此为键的一部分：未受影响行跨编辑/延伸保持同修订，
    /// 只有重建/内容变化行换新修订。
    pub fn line_style_rev(&self, logical: usize) -> Option<u64> {
        if self.lines.is_empty() || logical < self.base {
            return None;
        }
        self.line_revs.get(logical - self.base).copied()
    }

    fn alloc_line_rev(&mut self) -> u64 {
        let rev = self.next_line_rev;
        self.next_line_rev = self.next_line_rev.wrapping_add(1).max(1);
        rev
    }

    fn bump_style_epoch(&mut self) {
        self.style_epoch = self.style_epoch.wrapping_add(1);
    }

    /// 累计一次 `full_reparse`（返回给 `test_reparse_count` 探针读取）。常编译：
    /// 依赖方（editor 视图层）测试构建里本 crate 以普通依赖编译、cfg(test) 关闭，
    /// 计数必须在此处累积否则探针永远为 0；生产侧不读该字段，仅一个 usize 自增。
    fn bump_reparse_count(&mut self) {
        self.test_reparse_count += 1;
    }

    /// 「纯尾追加门控」是否被测试临时关闭（生产恒不关闭）。
    fn append_gate_temporarily_disabled(&self) -> bool {
        #[cfg(test)]
        {
            self.test_append_gate_disabled
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// 语言/色板等切换后丢弃全部增量缓存，下一请求整段重解析（整篇替换文档 / 换语言时
    /// 调用——清空缓存并把 `force_full` 置位，避免「新旧文档同为 version 0」命中旧颜色）。
    pub fn invalidate(&mut self) {
        self.lines.clear();
        self.saves.clear();
        self.line_revs.clear();
        self.dirty = None;
        self.pending = None;
        self.deferred_first = false;
        // 整篇替换/换语言 → 历史窗口快照一并作废（换 Buffer 后 version 归零，残留快照
        // 与「同 version 撞车」同危——快照携带 `gated_id`/`dark` 双保险，这里直接清空）。
        self.snapshots.clear();
        self.snapshot_clock = 0;
        self.force_full = true;
        self.bump_style_epoch();
    }

    /// 高亮缓存是否完全为空（首帧 / 整篇替换后；供 `build_rows` 的 P6「首帧零解析」
    /// 判定——缓存为空时首帧只渲染纯文本、不解析任何 syntect，让文件开头即刻可见）。
    /// 可见性：`editor`（视图层）的 `rows.rs` 跨 crate 消费 → 转 pub。
    pub fn is_cache_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// 切换语言（按 token/扩展名找语法；`None` 无高亮）。
    pub fn set_language(&mut self, language: Option<&str>) {
        let syntax = language.and_then(find_syntax);
        let same = match (self.syntax, syntax) {
            (Some(a), Some(b)) => std::ptr::eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.syntax = syntax;
            self.invalidate();
        }
    }

    /// 当前是否配置了语法高亮（无语法如 .txt 时为 false）。
    pub fn has_syntax(&self) -> bool {
        self.syntax.is_some()
    }

    /// 当前明暗色板配置（后台长行镜像高亮器按同配置构造）。
    pub fn is_dark(&self) -> bool {
        self.dark
    }

    /// 派生一个**隔离的空缓存高亮器**（沿用当前语言/明暗配置）：
    /// 后台长行解析使用，绝不共享/修改本实例的可见窗口缓存、行修订与回跳快照。
    pub fn fork_isolated(&self) -> Self {
        let mut fork = Self::new();
        fork.syntax = self.syntax;
        fork.dark = self.dark;
        fork
    }

    /// 切换明/暗色板（拖主题时调用）。快照存的 `Hsla` 依赖 `dark`，切色板一律作废
    /// （`force_full` 之外再加 `dark` 身份校验双保险）。
    pub fn set_dark(&mut self, dark: bool) {
        if self.dark != dark {
            self.dark = dark;
            self.snapshots.clear();
            self.snapshot_clock = 0;
            self.force_full = true;
            // 旧缓存行仍是旧色板颜色：全部行修订归零（标陈旧），下一次请求 force_full
            // 整段重解析落到新修订；全局 epoch 同步推进，任何样式缓存/存储都不会误命中。
            for rev in &mut self.line_revs {
                *rev = 0;
            }
            self.bump_style_epoch();
        }
    }

    /// 登记「最近一次编辑」的影响范围（`CodeEditor::apply_edit_synced` 在编辑后设置）：
    /// `min_row` = 受影响最小**编辑前**逻辑行；`tail_new` = 编辑后在**当前坐标**下首个
    /// 内容未变的尾部行（`= min_row + 新文本行数`）；`delta` = 净行增量（可负）。
    /// 下一个版本变更后的高亮请求消费一次；`None` 清除（整篇替换/打开/撤销重做走整段
    /// 重解析）。
    pub fn set_dirty(&mut self, dirty: Option<(usize, usize, i64)>) {
        // 编辑（`dirty = Some` 即近期内容变更登记）→ 全部快照失效：历史解析窗口内容已变，
        // 回跳不得复用旧颜色（主窗口仍走既有编辑增量路径）。整篇替换（`None`）由
        // `invalidate` 统一清。
        if dirty.is_some() {
            self.snapshots.clear();
            self.snapshot_clock = 0;
        }
        self.dirty = dirty;
    }

    /// 沉降当前主窗口为快照（LRU）：只在「即将失去当前窗口」（容量前移 drain、整段重锚/
    /// 恢复前）由调用方触发，每次 O(窗口)；滚动前进的命中/`extend_down` 路径零快照开销。
    /// 只对「与当前文档同 id 同版本、未被强刷、行数有界」的有效窗口做快照——编辑后版本
    /// 已跳变 / 换 Buffer / 超大窗口都拒绝（宁慢勿错，保守回落既有整段重解析）。
    fn snapshot_current(&mut self, doc_id: u64, version: u64) {
        if self.lines.is_empty()
            || self.force_full
            || self.gated_id != doc_id
            || self.gated_version != version
            || self.lines.len() > HL_SNAPSHOT_MAX_ROWS
        {
            return;
        }
        self.snapshots.push(HighlightSnapshot {
            doc_id,
            version,
            base: self.base,
            dark: self.dark,
            lines: self.lines.clone(),
            saves: self.saves.clone(),
            revs: self.line_revs.clone(),
            last_seen: self.snapshot_clock,
        });
        self.snapshot_clock = self.snapshot_clock.wrapping_add(1);
        self.evict_snapshots_overflow();
    }

    /// LRU 淘汰：快照数超过 `HL_SNAPSHOT_CAP` 时逐出最久未用（cap ≤ 4，线性扫 O(cap)）。
    fn evict_snapshots_overflow(&mut self) {
        while self.snapshots.len() > HL_SNAPSHOT_CAP {
            let mut oldest = 0usize;
            for i in 1..self.snapshots.len() {
                if self.snapshots[i].last_seen < self.snapshots[oldest].last_seen {
                    oldest = i;
                }
            }
            self.snapshots.remove(oldest);
        }
    }

    /// 回跳「半程续栈」：在整段重解析前先试最近解析过的快照——同文档同版本同明暗、且
    /// `base ≤ lo` 的快照里取「对 [lo − lookback, hi] 覆盖最多」者，从其重建主窗口：
    /// 快照覆盖到请求窗底 → 整窗复用（零 syntect）；只覆盖一半 → 从快照最后保存点续解析
    /// （只有窗口超出快照的部分付 syntect，等于 `extend_down` 从快照世界续栈）。
    ///
    /// 正确性约束：
    /// - 快照只做「与主窗口同版本相同的解析」：快照镜像取自真实解析，续栈的保存点起点
    ///   精确（`saves.len() == lines.len()` 不变量在快照里同样成立），`base` 取快照锚点、
    ///   `covered(lo, hi)` 由构造保证（`.base ≤ lo` 提前量 + 行数铺满）→ 返回切片起点不越界；
    /// - 跨快照/主窗口拼接无歧义：只从**单个覆盖最优的快照**续栈，不拆多个快照拼接
    ///   （跨边界有上下文断裂风险）；缓存上界之外统一续栈/整段重解析兜底；
    /// - 任何不确定（无快照命中 / `force_full` / 版本/文档/明暗不符）一律返回 `false` 落到
    ///   既有整段重解析（宁慢勿错）。
    fn try_restore_from_snapshot(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        version: u64,
    ) -> bool {
        // 即将重锚（整段重解析或恢复）都会丢弃当前主窗口 → 先把它沉降为快照（LRU），
        // 保证「回跳 → 再回跳」的往返各自命中、不打摆子。无效窗口由 `snapshot_current`
        // 内部守卫拒绝。
        self.snapshot_current(buffer.id(), version);
        if self.force_full {
            return false;
        }
        let need_start = lo.saturating_sub(lookback);
        // 有限容量线性扫（cap ≤ 4）：选覆盖最多者；`base > lo` 的快照够不着本请求（起点
        // 在请求窗之下），跳过。
        let mut best: Option<(usize, usize)> = None;
        for (idx, s) in self.snapshots.iter().enumerate() {
            if s.doc_id != buffer.id() || s.version != version || s.dark != self.dark {
                continue;
            }
            if s.base > lo {
                continue;
            }
            let s_end = s.base + s.lines.len();
            if s_end <= need_start {
                continue;
            }
            let cov = s_end.min(hi + 1).saturating_sub(s.base.max(need_start));
            if cov == 0 {
                continue;
            }
            if best.is_none_or(|(_, c)| cov > c) {
                best = Some((idx, cov));
            }
        }
        let Some((best_idx, _)) = best else {
            return false;
        };
        let mut snap = self.snapshots.remove(best_idx);
        // 命中快照探针自增：常编译原因同 `bump_reparse_count`（依赖方测试构建无 cfg(test)）。
        self.test_snapshot_hit_count += 1;
        let s_end = snap.base + snap.lines.len();
        let mut lines: Vec<Vec<(Range<usize>, Hsla)>> = Vec::with_capacity(hi + 1 - snap.base);
        let mut saves: Vec<ParseState> = Vec::with_capacity(hi + 1 - snap.base);
        let mut revs: Vec<u64> = Vec::with_capacity(hi + 1 - snap.base);
        // 1) 快照前缀直接复用（零 syntect；base 对齐到快照锚点，`covered` 提前量在其内）。
        let copy_hi = s_end.min(hi + 1);
        for i in 0..(copy_hi - snap.base) {
            lines.push(snap.lines[i].clone());
            saves.push(snap.saves[i].clone());
            // 快照行修订随快照镜像保存：恢复后继续沿用同修订 → 视图层
            // `StyleLineStore`/`RowCache` 可按同键复用（内容逐字节相同）。
            let old_rev = snap.revs.get(i).copied().unwrap_or(0);
            let rev = if old_rev == 0 {
                self.alloc_line_rev()
            } else {
                old_rev
            };
            revs.push(rev);
        }
        // 2) 快照末端 → 请求窗底：从快照最后保存点续解析（`cov > 0` ⇒ 快照非空 → `last()`
        //    恒 Some；同快照世界连续续栈，输出与「回看时所见」+「冷整段重解析」逐位一致）。
        if s_end <= hi {
            let dark = self.dark;
            let reset_syntax = self.syntax;
            let mut parser = snap
                .saves
                .last()
                .cloned()
                .unwrap_or_else(|| ParseState::new(syntax_set().find_syntax_plain_text()));
            for r in s_end..=hi {
                let rev = self.alloc_line_rev();
                // Extreme opaque 行：空样式 + 解析状态重置为全新 `ParseState`（确定性状态屏障，
                // 与 `full_reparse`/`extend_down`/`reparse_after_edit` 同口径）。
                if row_is_opaque(buffer, r) {
                    lines.push(Vec::new());
                    parser = ParseState::new(
                        reset_syntax.unwrap_or_else(|| syntax_set().find_syntax_plain_text()),
                    );
                    saves.push(parser.clone());
                    revs.push(rev);
                    continue;
                }
                let text = buffer.line_text(r);
                let mut style: Vec<(Range<usize>, Hsla)> = Vec::new();
                self.parse_line(&mut parser, text.as_ref(), &mut style, dark);
                lines.push(style);
                saves.push(parser.clone());
                revs.push(rev);
            }
        }
        self.lines = lines;
        self.saves = saves;
        self.line_revs = revs;
        self.bump_style_epoch();
        self.base = snap.base;
        self.gated_id = buffer.id();
        self.gated_version = version;
        self.dirty = None;
        self.pending = None;
        self.force_full = false;
        // touch：置为最近使用后放回 LRU（回跳后又回跳仍命中，避免往返各整段重解析一次）。
        snap.last_seen = self.snapshot_clock;
        self.snapshot_clock = self.snapshot_clock.wrapping_add(1);
        self.snapshots.push(snap);
        self.evict_snapshots_overflow();
        debug_assert!(self.covered(lo, hi));
        true
    }

    /// 重锚入口：先试快照半程续栈（回跳/回看命中 → 零或少量 syntect），否则整段重解析
    /// （旧行为）。替换 `full_reparse` 的调用点统一走这里，保证两路径不遗漏。
    fn reparse_or_restore(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        version: u64,
        line_count: usize,
    ) {
        if self.try_restore_from_snapshot(buffer, lo, hi, lookback, version) {
            return;
        }
        self.full_reparse(buffer, lo, hi, lookback, version, line_count);
    }

    /// 内部缓存起点行（含回看前缀；只用于命中判定，不对返回切片取行）。
    pub fn base(&self) -> usize {
        self.base
    }

    /// 缓存是否已覆盖 `[lo, hi]`（只读判定）。
    fn covered(&self, lo: usize, hi: usize) -> bool {
        lo >= self.base && hi.saturating_add(1) <= self.base.saturating_add(self.lines.len())
    }

    /// 只读覆盖查询（供视图层 fill 输出已缓存可见行）：仅当缓存对当前 buffer 有效
    /// （`!force_full && dirty.is_none() && gated_id == buffer.id() &&
    /// gated_version == buffer.version()` 且非空）且 `row ∈ [base, base+lines.len())` 时，
    /// 返回当前缓存连续覆盖末行 `base + lines.len() - 1`；否则 `None`。纯只读，不改任何
    /// 状态/访问钟/修订代际。
    #[doc(hidden)]
    pub fn valid_coverage_end(&self, buffer: &Buffer, row: usize) -> Option<usize> {
        if self.force_full
            || self.dirty.is_some()
            || self.lines.is_empty()
            || self.gated_id != buffer.id()
            || self.gated_version != buffer.version()
        {
            return None;
        }
        let end = self.base.saturating_add(self.lines.len());
        if row < self.base || row >= end {
            return None;
        }
        Some(end - 1)
    }

    /// 纯尾部追加门控（A0）：版本虽推进但变更完全落在当前已解析窗口之下，缓存仍准确。
    fn tail_append_gate_hit(&self, buffer: &Buffer, version: u64) -> bool {
        if self.force_full
            || self.lines.is_empty()
            || version == self.gated_version
            || self.dirty.is_some()
            || self.append_gate_temporarily_disabled()
        {
            return false;
        }
        let Some((start_version, start_row)) = buffer.tail_append() else {
            return false;
        };
        start_version <= self.gated_version.wrapping_add(1)
            && start_row >= self.base + self.lines.len()
    }

    /// 陈旧覆盖命中下的编辑增量是否能在编辑单帧预算内同步完成（与 `reparse_after_edit`
    /// 守卫同口径）：扫描跨度 `min_row..=hi` 行/字节均落 `EDIT_SYNC_BUDGET_*`。
    /// 普通视口编辑走 Quick 增量；超预算才让视图层转逐帧 fill，避免整窗同步重解析尖峰。
    fn edit_incremental_within_budget(
        &self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        version: u64,
        doc_id: u64,
    ) -> bool {
        if self.force_full
            || self.gated_id != doc_id
            || self.lines.is_empty()
            || version != self.gated_version.wrapping_add(1)
        {
            return false;
        }
        let Some((min_row, tail_new, delta)) = self.dirty else {
            return false;
        };
        if lo < self.base {
            return false;
        }
        if !(min_row > self.base || (min_row == self.base && self.base == 0)) {
            return false;
        }
        let old_end = self.base + self.lines.len();
        if min_row.saturating_sub(lookback) >= old_end {
            return false;
        }
        // P1-C：不再按 `|lo − min_row|` 判距离——单帧成本由下方扫描行/字节双门
        // 约束；`hi < min_row`（请求窗在编辑行之上、全是未变行）会在 `prepare_window`
        // 的早退命中，此处仅处理 `min_row..=hi` 跨度 ≤ 预算的窗口。
        let _ = lo;
        let r_first = min_row.max(tail_new.saturating_sub(1));
        if r_first > hi {
            return false;
        }
        let shift_r_first = if r_first < min_row {
            r_first as i64
        } else {
            r_first as i64 - delta
        };
        if shift_r_first >= old_end as i64 {
            return false;
        }
        if min_row < self.base
            || (min_row > self.base && min_row - 1 - self.base >= self.lines.len())
        {
            return false;
        }
        if hi.saturating_sub(min_row).saturating_add(1) > EDIT_SYNC_BUDGET_ROWS {
            return false;
        }
        parse_bytes_in_window(
            buffer,
            min_row,
            hi,
            EDIT_SYNC_BUDGET_BYTES,
            EDIT_SYNC_BUDGET_ROWS,
        ) <= EDIT_SYNC_BUDGET_BYTES
    }

    /// 滚动相关的「快速路径」判定：缓存覆盖请求窗口（直接命中），或缺口小到走
    /// `extend_down` 即可（廉价且作用域栈完整）→ 返回 `true`，调用方继续走
    /// `highlight_window`（命中/小扩展两路径）。
    ///
    /// 预算双闸（行数 + 解析字节，二者任一超限即延后）：Extreme opaque 行不计解析字节
    /// （不调用 syntect，可直接填空覆盖），Long/Normal 行按其行字节计入——防「少行 +
    /// 巨型行」窗口绕过行数门限把整行解析压到 UI 线程。
    ///
    /// 否则（缺口超单帧预算下跳 / 上移越过 base，需要有界重锚 `full_reparse`）→ 返回
    /// `false`，并把窗口登记为 `pending`（本帧不重锚，帧廉价）；滚动停住后由
    /// [`Self::settle_pending`] 补一次重锚。见 [`Self::pending`] 字段说明。
    pub fn accept_deferred(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> bool {
        matches!(
            self.accept_deferred_with_visible(buffer, lo, hi, lookback, lo),
            VisibleAccept::Quick
        )
    }

    /// 同 [`Self::accept_deferred`]，但区分「可见行区间」`[visible_lo, hi]`：
    /// 上滚小步时顶部过扫 `lo < base` 尚未入缓存、但可见行（至窗口底）已覆盖 →
    /// 返回 [`VisibleAccept::Partial`]，调用方只渲染已覆盖子区间、顶部过扫留空待补，
    /// **不因过扫缺口触发整窗重锚**；`settle_pending` 也不应由该窗口触发（不置 pending）。
    ///
    /// 兼容性：`accept_deferred` 传入 `visible_lo = lo` → 旧语义（只认全窗覆盖/小扩展）。
    #[doc(hidden)]
    pub fn accept_deferred_with_visible(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        visible_lo: usize,
    ) -> VisibleAccept {
        if self.covered(lo, hi) {
            // 覆盖命中仅在缓存仍对当前文档/版本/明暗有效时免解析；编辑/换色板/换文档等
            // 陈旧缓存命中若整窗+回看超单帧同步预算，不得让 `highlight_window` 同步
            // 整窗重锚/编辑重解析（旧路径 100–180ms 尖峰）→ 转 Deferred 由逐帧 fill 承担。
            let doc_id = buffer.id();
            let version = buffer.version();
            let stale = self.force_full
                || self.gated_id != doc_id
                || self.dirty.is_some()
                || (version != self.gated_version
                    && !self.tail_append_gate_hit(buffer, version));
            if !stale
                || self.syntax.is_none()
                || self.edit_incremental_within_budget(
                    buffer, lo, hi, lookback, version, doc_id,
                )
            {
                self.pending = None;
                return VisibleAccept::Quick;
            }
            let sync_start = lo.saturating_sub(lookback);
            let sync_rows = hi.saturating_sub(sync_start).saturating_add(1);
            let sync_bytes = parse_bytes_in_window(
                buffer,
                sync_start,
                hi,
                EXTEND_SYNC_BUDGET_BYTES,
                EXTEND_SYNC_BUDGET_ROWS,
            );
            if sync_rows <= EXTEND_SYNC_BUDGET_ROWS && sync_bytes <= EXTEND_SYNC_BUDGET_BYTES {
                self.pending = None;
                return VisibleAccept::Quick;
            }
            self.pending = Some((lo, hi, lookback));
            return VisibleAccept::Deferred;
        }
        // 首屏（缓存为空）：
        // - 无语法（.txt）→ 同步立即上色（建缓存只是填空样式，代价≈0）；
        // - 有语法但首窗小（≤ HL_OPEN_FIRST_SYNC_MAX_ROWS 行且解析字节 ≤
        //   HL_OPEN_FIRST_SYNC_MAX_BYTES）→ 同步整窗上色（快、首屏全彩）；
        // - 有语法且首窗大/字节超预算 → **延后分片补色**：本帧先出纯文本（不空白），颜色由
        //   宿主 `syntect_fill_deferred` 每帧按预算从可见顶往下补。**不置 pending**：置了会让
        //   下一帧 `settle` 对整窗同步重锚，又把首帧冻结打回来。
        if self.lines.is_empty() {
            let window_rows = hi.saturating_sub(lo).saturating_add(1);
            let rows_ok = window_rows <= HL_OPEN_FIRST_SYNC_MAX_ROWS;
            // 行数已超预算时不再做字节统计（远窗/大窗避免遍历整个窗口）；有语法且行数
            // 在门内才需字节预算判定（无语法直接同步）。
            let window_bytes = if rows_ok && self.syntax.is_some() {
                parse_bytes_in_window(
                    buffer,
                    lo,
                    hi,
                    HL_OPEN_FIRST_SYNC_MAX_BYTES,
                    HL_OPEN_FIRST_SYNC_MAX_ROWS,
                )
            } else {
                0
            };
            if self.syntax.is_none()
                || (rows_ok && window_bytes <= HL_OPEN_FIRST_SYNC_MAX_BYTES)
            {
                // 首屏走快路径（建缓存只是填空样式/opaque 行，代价≈0）
                return VisibleAccept::Quick;
            }
            // 延后分片补色：首帧先出纯文本、颜色逐帧补（不置 pending，避免 settle 整窗重锚）。
            self.deferred_first = true;
            return VisibleAccept::Deferred;
        }
        // 上滚小步：`lo` 落在缓存 base 之上（顶部过扫缺口），但可见行到窗口底都已被
        // 当前缓存覆盖（或仅窗口底部小缺口 ≤ `EXTEND_SYNC_BUDGET_*`，由 view 的 Partial
        // 分支用 `highlight_window_with_revs(cov_lo, hi)` 同步 extend 补齐）→ 允许部分渲染；
        // 缺口交下一帧 `fill_top_overscan_bounded` 有界补齐（不置 pending、不触发 settle
        // 整窗重锚）。陈旧缓存（编辑/主题/换文档）不得 Partial，走既有 Deferred/pending。
        let doc_id = buffer.id();
        let version = buffer.version();
        let stale = self.force_full
            || self.gated_id != doc_id
            || self.dirty.is_some()
            || (version != self.gated_version
                && !self.tail_append_gate_hit(buffer, version));
        if lo < self.base && !stale {
            let vis_lo = visible_lo.max(lo).min(hi);
            if vis_lo >= self.base && self.base <= hi {
                let cached_end = self.base + self.lines.len() - 1;
                let full_covered = hi <= cached_end && self.covered(vis_lo, hi);
                let small_bottom_gap = hi > cached_end
                    && vis_lo <= cached_end
                    && (hi - cached_end) <= EXTEND_SYNC_BUDGET_ROWS
                    && parse_bytes_in_window(
                        buffer,
                        cached_end + 1,
                        hi,
                        EXTEND_SYNC_BUDGET_BYTES,
                        EXTEND_SYNC_BUDGET_ROWS,
                    ) <= EXTEND_SYNC_BUDGET_BYTES;
                if full_covered || small_bottom_gap {
                    self.pending = None;
                    return VisibleAccept::Partial(self.base);
                }
            }
        }
        let needs_reanchor = if lo >= self.base {
            let cached_end = self.base + self.lines.len();
            if hi.saturating_add(1) > cached_end {
                let gap_rows = hi.saturating_sub(cached_end).saturating_add(1);
                // 先判行数门限（短路）：远跳 gap_rows 超预算时绝不调用字节统计遍历整个缺口。
                let over_budget = gap_rows > EXTEND_SYNC_BUDGET_ROWS
                    || parse_bytes_in_window(
                        buffer,
                        cached_end,
                        hi,
                        EXTEND_SYNC_BUDGET_BYTES,
                        EXTEND_SYNC_BUDGET_ROWS,
                    ) > EXTEND_SYNC_BUDGET_BYTES;
                over_budget
            } else {
                false
            }
        } else {
            // 上移出缓存（可见行也未覆盖）：`highlight_window` 也会走整段重解析，同样贵 → 同样延后。
            true
        };
        if needs_reanchor {
            self.pending = Some((lo, hi, lookback));
            VisibleAccept::Deferred
        } else {
            VisibleAccept::Quick
        }
    }

    /// 消费并执行一次被延后的有界重锚（`full_reparse`），返回是否已补齐缓存。
    /// 滚动安定（相邻帧请求窗口一致）时由调用方触发：本帧用真颜色、之后命中缓存。
    pub fn settle_pending(&mut self, buffer: &Buffer) -> bool {
        let Some((lo, hi, lookback)) = self.pending.take() else {
            return false;
        };
        let version = buffer.version();
        let line_count = buffer.line_count();
        // 防御：pending 窗口可能在「Buffer 已被换成更小文档」后仍用陈旧 hi 重锚 → 重解析
        // 会把缓存撑到超出当前行数的占位行（缓存宣称覆盖不存在的行）。与
        // `highlight_window` 同款 clamp 到当前 buffer 行数（line_count ≥ 1，saturating 兜底）。
        let last = line_count.saturating_sub(1);
        let lo = lo.min(last);
        let hi = hi.min(last);
        // 回跳 settle（上移出缓存）优先试快照半程续栈，命中则不用整段重解析。
        self.reparse_or_restore(buffer, lo, hi, lookback, version, line_count);
        self.covered(lo, hi)
    }

    /// 当前被延后的高亮窗口（滚动中为 `Some`；供调用方判断「相邻帧窗口一致→滚动已停」）。
    pub fn pending(&self) -> Option<(usize, usize, usize)> {
        self.pending
    }

    /// 只读复用查询（Sticky 钉头等独立浮层用）：若主缓存当前窗口或历史 LRU 快照已
    /// 覆盖 `row`，且文档 id / 版本 / 明暗色板一致、行修订有效（非 0），直接返回
    /// `(来源, 行修订, 该行 runs)`。**纯只读**：不触发 take/解析/epoch/LRU 访问钟
    /// 变更、不改 base/window/pending/reparse_count（调用方据此与正文按同修订键经
    /// `StyleLineStore` 共享样式）。
    #[doc(hidden)]
    #[allow(clippy::type_complexity)]
    pub fn cached_row_for_reuse(
        &self,
        buffer: &Buffer,
        row: usize,
        dark: bool,
    ) -> Option<(CachedRowOrigin, u64, &[(Range<usize>, Hsla)])> {
        let doc_id = buffer.id();
        let version = buffer.version();
        if self.force_full || self.dark != dark || self.dirty.is_some() {
            return None;
        }
        // ① 主缓存优先（当前窗口与 buffer 同 id/版本，行修订有效）。
        if !self.lines.is_empty()
            && self.gated_id == doc_id
            && self.gated_version == version
            && row >= self.base
        {
            let idx = row - self.base;
            if let (Some(runs), Some(&rev)) = (self.lines.get(idx), self.line_revs.get(idx))
                && rev != 0
            {
                return Some((CachedRowOrigin::Main, rev, runs.as_slice()));
            }
        }
        // ② 其次历史快照（只读扫描，不动 LRU 访问钟/顺序）；多份命中取最近使用。
        let mut best: Option<usize> = None;
        for (i, s) in self.snapshots.iter().enumerate() {
            if s.doc_id != doc_id || s.version != version || s.dark != self.dark {
                continue;
            }
            if row < s.base {
                continue;
            }
            let idx = row - s.base;
            if idx >= s.lines.len() {
                continue;
            }
            let rev = s.revs.get(idx).copied().unwrap_or(0);
            if rev == 0 {
                continue;
            }
            if best.is_none_or(|b| s.last_seen > self.snapshots[b].last_seen) {
                best = Some(i);
            }
        }
        if let Some(i) = best {
            let s = &self.snapshots[i];
            let idx = row - s.base;
            return Some((
                CachedRowOrigin::Snapshot,
                s.revs[idx],
                s.lines[idx].as_slice(),
            ));
        }
        None
    }

    /// 有界补齐顶部过扫缺口（[`VisibleAccept::Partial`] 的下一帧落地）：
    /// 当前主缓存覆盖 `[base, …)`、请求窗 `lo < base` 且 `[base, hi]` 已覆盖时，
    /// 从 `new_base = lo - lookback` 用新解析器解析到 `base`（含 `base` 做收敛判定）：
    /// - `base` 行样式 + 保存点与主缓存第 0 行一致 ⇒ 由确定性后续行全同，仅把
    ///   `[new_base, base)` 前插为主缓存前缀（原缓存行/修订原样保留），代价
    ///   `O(lookback + 过扫缺口)`；
    /// - 不一致（多行作用域跨越 `base`，说明旧缓存上下文已过时/错色）⇒ 仅当总范围
    ///   `[new_base, hi]` 同时落行数+字节预算时，才先沉降快照再有界整窗重锚
    ///   （`full_reparse`，保证与 fresh oracle 逐行逐样式一致）；
    /// - **分级预算门控**：前缀收敛路径只按实际解析范围 `[new_base, base]`（含回看/
    ///   小缺口/边界收敛行）走 `TOP_FILL_PREFIX_BUDGET_*`，不被窗口底部过扫 `hi`
    ///   误拒；失配整窗重锚路径再按总范围 `[new_base, hi]` 走 `EXTEND_SYNC_BUDGET_*`。
    ///   任一超限返回 `BudgetDenied`；前缀已解析行只作临时判定丢弃，不修改主缓存
    ///   `lines/base/saves/line_revs/style_epoch/pending`；
    /// - 超预算/状态不符 ⇒ 返回 `BudgetDenied`/`NotApplicable` 且不改任何主状态。
    ///
    /// 兼容包装：返回 `true` 表示请求窗 `[lo, hi]` 现已完整覆盖（`Covered`/`Filled`）。
    #[doc(hidden)]
    pub fn fill_top_overscan_bounded(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> bool {
        matches!(
            self.fill_top_overscan_bounded_outcome(buffer, lo, hi, lookback),
            TopFillOutcome::Covered | TopFillOutcome::Filled
        )
    }

    /// 同 [`Self::fill_top_overscan_bounded`]，但显式返回 [`TopFillOutcome`] 供视图层
    /// 区分「预算拒绝（记录 no-retry，窗口/版本变化后再试）」与其它状态。
    #[doc(hidden)]
    pub fn fill_top_overscan_bounded_outcome(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> TopFillOutcome {
        let line_count = buffer.line_count();
        if line_count == 0 {
            return TopFillOutcome::NotApplicable;
        }
        let last = line_count - 1;
        let lo = lo.min(last);
        let hi = hi.min(last);
        if lo > hi {
            return TopFillOutcome::NotApplicable;
        }
        // 版本/状态失效校验必须先于 `covered`：陈旧缓存即使行数覆盖请求窗也不得报
        // `Covered`（否则调用方误以为已按当前版本/色板/语言着色而跳过补齐）。
        let version = buffer.version();
        if self.force_full
            || self.lines.is_empty()
            || self.dirty.is_some()
            || self.gated_id != buffer.id()
            || self.gated_version != version
            || self.saves.len() != self.lines.len()
            || self.line_revs.len() != self.lines.len()
        {
            return TopFillOutcome::NotApplicable;
        }
        if self.covered(lo, hi) {
            return TopFillOutcome::Covered;
        }
        // 只处理「顶部过扫缺口」：lo 在 base 之上，且 base..=hi 已被主缓存覆盖。
        if lo >= self.base || self.base > hi || !self.covered(self.base, hi) {
            return TopFillOutcome::NotApplicable;
        }
        let tail = self.base;
        let new_base = lo.saturating_sub(lookback);
        let pre_len = tail - new_base;
        // 前缀收敛路径预算：只统计实际解析范围 `[new_base, base]`（含边界收敛行），
        // 不含窗口底部过扫 `hi`；行数先短路，再统计可解析字节（opaque 计 0）。
        // 超限直接拒绝（该范围也是失配整窗重锚的子集，因此总预算必同样超限）。
        let prefix_rows = pre_len.saturating_add(1);
        if prefix_rows > TOP_FILL_PREFIX_BUDGET_ROWS
            || parse_bytes_in_window(
                buffer,
                new_base,
                tail,
                TOP_FILL_PREFIX_BUDGET_BYTES,
                TOP_FILL_PREFIX_BUDGET_ROWS,
            ) > TOP_FILL_PREFIX_BUDGET_BYTES
        {
            return TopFillOutcome::BudgetDenied;
        }
        let Some(syntax) = self.syntax else {
            // 无语法（.txt）：空样式 + 占位保存点（与 full_reparse 无语法分支同口径），
            // 新前缀修订用固定 1（空样式与内容无关，可跨帧复用）。
            let plain = syntax_set().find_syntax_plain_text();
            let fresh = ParseState::new(plain);
            let mut lines: Vec<Vec<(Range<usize>, Hsla)>> = Vec::with_capacity(pre_len);
            let mut saves: Vec<ParseState> = Vec::with_capacity(pre_len);
            let mut revs: Vec<u64> = Vec::with_capacity(pre_len);
            for _ in 0..pre_len {
                lines.push(Vec::new());
                saves.push(fresh.clone());
                revs.push(1);
            }
            lines.append(&mut self.lines);
            saves.append(&mut self.saves);
            revs.append(&mut self.line_revs);
            self.lines = lines;
            self.saves = saves;
            self.line_revs = revs;
            self.base = new_base;
            self.bump_style_epoch();
            debug_assert!(self.covered(lo, hi));
            return TopFillOutcome::Filled;
        };
        let dark = self.dark;
        let mut parser = ParseState::new(syntax);
        let mut pre_lines: Vec<Vec<(Range<usize>, Hsla)>> = Vec::with_capacity(pre_len);
        let mut pre_saves: Vec<ParseState> = Vec::with_capacity(pre_len);
        let mut converged = false;
        for row in new_base..=tail {
            let (style, save) = if row_is_opaque(buffer, row) {
                parser = ParseState::new(syntax);
                (Vec::new(), parser.clone())
            } else {
                let text = buffer.line_text(row);
                let mut style: Vec<(Range<usize>, Hsla)> = Vec::new();
                self.parse_line(&mut parser, text.as_ref(), &mut style, dark);
                (style, parser.clone())
            };
            if row == tail {
                // 逐行确定性：`tail` 行的样式 + 解析状态与主缓存首行完全一致 ⇒ 其下
                // 所有旧缓存行与从 new_base 续解析的 fresh 结果逐位相同。
                converged = style == self.lines[0] && save == self.saves[0];
                break;
            }
            pre_lines.push(style);
            pre_saves.push(save);
        }
        if converged {
            let mut revs: Vec<u64> = Vec::with_capacity(pre_len);
            for _ in 0..pre_len {
                revs.push(self.alloc_line_rev());
            }
            pre_lines.append(&mut self.lines);
            pre_saves.append(&mut self.saves);
            revs.append(&mut self.line_revs);
            self.lines = pre_lines;
            self.saves = pre_saves;
            self.line_revs = revs;
            self.base = new_base;
            self.bump_style_epoch();
            debug_assert!(self.covered(lo, hi));
            return TopFillOutcome::Filled;
        }
        // 上下文跨过 base（多行注释/字符串等）：旧缓存行样式已与 fresh 锚点不一致。
        // 已解析前缀只作临时判定丢弃；只有总范围 `[new_base, hi]` 落行数+字节双门
        // 才允许同步整窗重锚，否则 BudgetDenied 且主状态原样保留。
        let total_rows = hi.saturating_sub(new_base).saturating_add(1);
        if total_rows > EXTEND_SYNC_BUDGET_ROWS
            || parse_bytes_in_window(
                buffer,
                new_base,
                hi,
                EXTEND_SYNC_BUDGET_BYTES,
                EXTEND_SYNC_BUDGET_ROWS,
            ) > EXTEND_SYNC_BUDGET_BYTES
        {
            return TopFillOutcome::BudgetDenied;
        }
        self.snapshot_current(buffer.id(), version);
        self.full_reparse(buffer, lo, hi, lookback, version, line_count);
        if self.covered(lo, hi) {
            TopFillOutcome::Filled
        } else {
            TopFillOutcome::NotApplicable
        }
    }

    /// 请求可见行窗口 `[lo, hi]`（含两端）的高亮。返回**与请求窗口对齐**的
    /// 切片：第 0 项 = `lo` 行、长度 = `hi - lo + 1`（缓存命中返回子切片，未命中
    /// 从 `lookback` 回看起点重解析后也裁剪成同样对齐——两条路径必须一致）。
    ///
    /// 内容未变（滚动）→ 命中 / 向下扩展；版本变且有 `set_dirty` 登记 → 编辑增量
    /// （局部重解析 + 收敛早退）；否则整段重解析。
    pub fn highlight_window(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> &[Vec<(Range<usize>, Hsla)>] {
        self.highlight_window_impl(buffer, lo, hi, lookback, false).0
    }

    /// 同 [`Self::highlight_window`]，但同时返回与窗口对齐的**行级样式修订**切片
    /// （供视图层不可变行样式存储按行修订复用，避免整窗克隆/转换）。
    #[doc(hidden)]
    pub fn highlight_window_with_revs(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> (&[Vec<(Range<usize>, Hsla)>], &[u64]) {
        self.highlight_window_impl(buffer, lo, hi, lookback, false)
    }

    /// 强制有界重锚的窗口请求（同 [`Self::highlight_window_with_revs`] 返回对齐切片）：
    /// 跳过 `prepare_window` 的缓存命中/向下扩展桥接，直接走 [`Self::reparse_or_restore`]
    /// （`full_reparse` 锚点 `lo - lookback`，或快照半程续栈）——远跳时即使旧缓存尾到
    /// `lo` 的缺口 ≤ `EXTEND_SYNC_BUDGET_ROWS` 也不得 `extend_down` 逐行解析永不出屏的
    /// 桥接行，单帧解析量固定为 O(lookback + hi - lo + 1)。分片补色首帧（缓存失效/不覆盖
    /// `start`）用它保证每帧只解析 `lookback + 预算` 行。
    #[doc(hidden)]
    pub fn reanchor_window_with_revs(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
    ) -> (&[Vec<(Range<usize>, Hsla)>], &[u64]) {
        self.highlight_window_impl(buffer, lo, hi, lookback, true)
    }

    fn highlight_window_impl(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        force_reanchor: bool,
    ) -> (&[Vec<(Range<usize>, Hsla)>], &[u64]) {
        let line_count = buffer.line_count();
        if line_count == 0 {
            let changed = !self.lines.is_empty()
                || !self.saves.is_empty()
                || !self.line_revs.is_empty()
                || self.base != 0
                || self.gated_version != 0
                || self.dirty.is_some();
            self.lines.clear();
            self.saves.clear();
            self.line_revs.clear();
            self.base = 0;
            self.gated_version = 0;
            self.dirty = None;
            self.pending = None;
            self.force_full = false;
            if changed {
                self.bump_style_epoch();
            }
            return (&self.lines, &self.line_revs);
        }
        let lo = lo.min(line_count - 1);
        let hi = hi.min(line_count - 1);
        let version = buffer.version();
        // WY_TRACE breakdown：语法高亮窗口解析段（命中/扩展/编辑增量/整段重解析）。
        let _t_hl = crate::prof::begin();
        // VUICK_DIAG 临时打点（真机取证用，默认零开销）：大档「全部替换」后首帧
        // 高亮窗口请求的耗时与解析跨度（判别 142s 全档重解析回归 vs 有界重锚 ~280ms）。
        let _diag_hl = std::env::var_os("VUICK_DIAG")
            .map(|_| (std::time::Instant::now(), self.lines.len(), self.base));

        // 全部可变操作集中在 prepare（命中 / 扩展 / 编辑增量 / 整段重解析），
        // 结束后才借 `self.lines` 返回切片——避免「返回切片潜伏借用」与可变操作冲突。
        // `force_reanchor`（[`Self::reanchor_window_with_revs`]）跳过缓存命中/桥接扩展，
        // 直接走有界重锚 `reparse_or_restore`（锚点 lo−lookback / 快照恢复）。
        if force_reanchor {
            self.reparse_or_restore(buffer, lo, hi, lookback, version, line_count);
            debug_assert!(self.covered(lo, hi));
        } else {
            self.prepare_window(buffer, lo, hi, lookback, version, line_count);
        }

        // 读取对齐切片（prepare 保证缓存覆盖 [lo, hi] 且 base ≤ lo）。
        let rel = lo - self.base;
        let need = hi - lo + 1;
        crate::prof::end("ed.hl_window", _t_hl);
        if let Some((_t0, old_len, old_base)) = _diag_hl {
            eprintln!(
                "[HL-DIAG] lo={lo} hi={hi} cache_old=({old_base},+{old_len}) cache_now=(base={},+{}) 全档={line_count} 行 耗时={:.1}ms (W=1 逐行; W=0 有界重锚优先)",
                self.base,
                self.lines.len(),
                _t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        (&self.lines[rel..rel + need], &self.line_revs[rel..rel + need])
    }

    /// 确保缓存覆盖 `[lo, hi]`（做一些可变重建）。见 [`Self::highlight_window`] 的
    /// 三条路径。
    fn prepare_window(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        version: u64,
        line_count: usize,
    ) {
        // 容量自愈：缓存保存点远超「请求窗口 + 回看」时，把 base 前移到 `lo - lookback`
        // 并丢弃顶部旧行（缓存的最高行不变，覆盖 [lo, hi] 不受影响）——防止大文档一路
        // 向下滚动让 `extend_down` 把保存点缓存单调涨到 O(全文)（内存 + 事后增量前缀
        // 深拷贝成本）。滚动回跳/编辑在 `lo - lookback` 之上时回落到整段重解析即可。
        if !self.force_full && !self.lines.is_empty() {
            let needed = (hi - lo + 1).saturating_add(lookback);
            let cap = needed.saturating_mul(2).max(needed.saturating_add(64));
            if self.lines.len() > cap {
                // 防御：`lines`/`saves` 必须逐行同步（`full_reparse` 无语法分支曾只填
                // lines 不填 saves，导致 `saves.drain(..drop)` 越界 panic）。debug 下
                // 断言不变量；release 下 `drop` 同时按 `saves.len()` 钳位防越界再现。
                debug_assert_eq!(self.lines.len(), self.saves.len());
                debug_assert_eq!(self.lines.len(), self.line_revs.len());
                let new_base = lo.saturating_sub(lookback).max(self.base);
                let drop = new_base
                    .saturating_sub(self.base)
                    .min(self.lines.len())
                    .min(self.saves.len());
                if drop > 0 {
                    // 即将丢弃顶部旧行（离开保护区）→ 先把整窗沉降为快照，回跳回这片区域
                    // 从快照半程续栈，不再整段重解析。无语法空样式窗口沉降快照无益但无害
                    // （`snapshot_current` 按行数/版本/文档/明暗自检）。
                    self.snapshot_current(buffer.id(), version);
                    self.lines.drain(..drop);
                    self.saves.drain(..drop);
                    self.line_revs.drain(..drop.min(self.line_revs.len()));
                    self.base = new_base;
                    // 缓存覆盖范围/内容被裁剪（`base` 前移、被丢弃行不再可见）→ 全局样式
                    // 代际推进，避免视图层按旧 epoch 误判行样式/覆盖未变。
                    self.bump_style_epoch();
                }
            }
        }

        // A0) 渐进打开「纯尾追加」门控（P1）：版本虽推进，但变更完全落在当前已解析窗口
        // `[base, base+lines.len())` 之下——`append_chunk` 只在全文尾部追加新行、窗口内
        // 既有行内容未动 → 缓存仍准确，无需对可视窗口整段重解析（大 .rs 每块 ~91ms）。
        // 把 `gated_version` 对齐到当前版本，接着走「内容未变」路径（命中 / `extend_down`
        // 续解析，滚进新块区域时颜色正确落位）。条件：
        // - 无在途编辑登记（编辑即使被 `apply_edit` 清零标记，本帧 `set_dirty` 也已喂入，
        //   双保险）且未强刷；
        // - 追加运行自上次缓存版本之后开始（`start_version ≤ gated_version+1`；若不成立，
        //   说明中间隔着一次非追加变更，缓存可能过期）；
        // - 追加起点行 ≥ 当前缓存上界（`base + lines.len()`，追加区**完全**落在已解析窗口
        //   之下）。非恒成立：缓存若在追加运行**期间**重建过（缓存尾已含部分追加行），
        //   此护栏拒绝命中、保守落整段重解析（代价=旧行为一次重解析，保住正确性）。
        if self.tail_append_gate_hit(buffer, version) {
            self.gated_version = version;
        }

        // P1-C：编辑在请求窗之下（`hi < min_row`）→ 请求窗内全是编辑前的未变行，
        // 且旧缓存已覆盖请求窗 → 直接命中旧缓存，不推进 `gated_version`、不清
        // `dirty`（编辑增量留给随后覆盖到编辑行的 fill 切片）。避免编辑帧首片
        // 因版本跳变 + 编辑行在窗外而回落 `full_reparse` 重分配行修订、毁掉未受
        // 影响行的 RowCache/StyleLineStore 复用。
        if !self.force_full
            && self.gated_id == buffer.id()
            && version == self.gated_version.wrapping_add(1)
            && !self.lines.is_empty()
            && let Some((min_row, _, _)) = self.dirty
            && min_row > hi
            && self.covered(lo, hi)
        {
            return;
        }

        // A) 内容未变：命中缓存；窗口下移出缓存则向下扩展（只解析新行）。
        if !self.force_full && version == self.gated_version && !self.lines.is_empty() {
            if self.covered(lo, hi) {
                return;
            }
            // 向下扩展：新请求窗口底超出缓存上界（滚动下移路径）。
            if lo >= self.base {
                let cached_end = self.base + self.lines.len();
                if hi + 1 > cached_end {
                    // 缺口超过单帧同步预算（行数或解析字节，Extreme opaque 行计 0 字节）
                    // → 有界重锚（O(窗口+回看)），避免逐行解析整个缺口卡死 UI 线程；
                    // 缺口 ≤ 预算则正常向下扩展（滚轮/惯性微跳，作用域栈完整）。
                    let gap = hi.saturating_sub(cached_end).saturating_add(1);
                    // 行数超预算短路（不扫整个缺口做字节统计）；行数合规才看字节预算。
                    let gap_over_budget = gap > EXTEND_SYNC_BUDGET_ROWS
                        || parse_bytes_in_window(
                            buffer,
                            cached_end,
                            hi,
                            EXTEND_SYNC_BUDGET_BYTES,
                            EXTEND_SYNC_BUDGET_ROWS,
                        ) > EXTEND_SYNC_BUDGET_BYTES;
                    if gap_over_budget {
                        // 有界重锚（O(窗口+回看)）：先试快照半程续栈（命中回跳区域则零/少
                        // syntect），否则整段重解析——避免逐行解析整个缺口卡死 UI 线程。
                        self.reparse_or_restore(buffer, lo, hi, lookback, version, line_count);
                        return;
                    }
                    self.extend_down(buffer, cached_end, hi);
                    if self.covered(lo, hi) {
                        return;
                    }
                }
            }
            // 还差 → 窗口上移越过 base，落到整段重解析（D）。
        }

        // B) 编辑增量：恰逢「自上次缓存以来**恰好一次**编辑」且登记了最近编辑 →
        // 局部重解析 + 收敛早退。多次编辑在同一帧合并（长按/IME 组合/编辑+滚动同帧）
        // 会使单槽 `hl_dirty` 只反映最后一次编辑的 delta/位移 → 位移映射失真，可能
        // 造成错误收敛（错位复制）；此时回落到整段重解析（正确且代价=旧实现）。
        if !self.force_full
            && version == self.gated_version.wrapping_add(1)
            && !self.lines.is_empty()
            && lo >= self.base
            && let Some((min_row, tail_new, delta)) = self.dirty
            && (min_row > self.base
                || (min_row == self.base && self.base == 0)) // P4-3：文首编辑无上游作用域，增量安全
            && min_row.saturating_sub(lookback) < self.base + self.lines.len()
        {
            // 编辑增量：从 `min_row`（编辑行）直接用**编辑前一行保存点**
            // `old_saves[min_row-1]` 恢复作用域（min_row-1 及之前内容未变，快照即准确），
            // 不再从 `min_row - lookback` 重解析回看行——普通字符输入一行的重解析即可
            // 收敛（lookback 只在窗口顶 base 边界才需要，此时 min_row == base 用全新状态）。
            // 原实现每键重解析 16 行回看 + 窗口行，debug 下 syntect 逐行 parse 是
            // 大文档 .rs 输入卡顿主因（hl_reparse_ok ~36ms/次）。
            // 注意：条件用**严格 `min_row > base`**——若编辑恰在缓存起点行（min_row==base），
            // 上一行保存点 `min_row-1` 不存在，用全新 ParseState 会丢多行注释/字符串
            // 作用域，此时落 full_reparse（从 lo-lookback 重建，上下文完整，与原实现一致）。
            let reenter = min_row;
            let ok = self.reparse_after_edit(buffer, lo, reenter, hi, min_row, tail_new, delta);
            if ok && self.covered(lo, hi) {
                self.gated_version = version;
                self.dirty = None;
                return;
            }
            // 未达成（语言未配置 / 切片仍不够）→ 落到整段重解析（D）；重解析会清空 dirty。
        }

        // D) 整段重解析（或回跳快照半程续栈）：从 lo - lookback 起建缓存（打开/整篇
        // 替换/滚动上移出缓存/编辑在缓存起点之上等）。代价 O(窗口 + 回看)，与文档总大小
        // 无关；回跳命中快照时降到零/少量 syntect。
        self.reparse_or_restore(buffer, lo, hi, lookback, version, line_count);
    }

    /// 整段重解析建缓存：锚点 = `lo - lookback`，覆盖到请求窗口底 `hi`。
    /// 代价 O(窗口 + 回看)，与文档/缺口总大小无关；供打开/整篇替换/滚动上下移出缓存/
    /// 大缺口下跳回锚共用。**注意**：从文档深处用全新 `ParseState` 起锚，多行构造
    /// （块注释/多行字符串）的着色在作用域栈落定前是近似值——与「向上滚出缓存→整段
    /// 重解析」既有的取舍一致。
    fn full_reparse(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        hi: usize,
        lookback: usize,
        version: u64,
        line_count: usize,
    ) {
        // 常编译：供依赖方（editor 视图层）测试的 `test_reparse_count` 探针读取。
        self.bump_reparse_count();
        let start = lo.saturating_sub(lookback).min(line_count.saturating_sub(1));
        // 预热：仅「空缓存 + 文档头 + 小文档（≤ HL_OPEN_FIRST_SYNC_WARM_MAX_DOC）」首窗
        // 时预解析 ≤2×视口（封顶 `EXTEND_SYNC_BUDGET_ROWS`）并保存每行作用域保存点——
        // 打开后首次下滚由 `extend_down` 从保存点连续续栈（不整段重锚）。大文档走分片
        // 补色，若继续预热会一次性多解析 160 行（~240ms）把首帧又冻结回白屏（违背
        // 「先出纯文本」意图），故跳过——分片补色本身逐帧从保存点续栈，滚进新行等价平滑。
        let requested_hi = hi;
        // 预热：额外预解析 ≤2×视口（封顶 `EXTEND_SYNC_BUDGET_ROWS`=160 行，与 db6c9a9
        // 旧语义一致）——确保窗口 ≤160 行时总预热与旧版一致。
        let window_rows = hi.saturating_sub(lo).saturating_add(1);
        let mut warm_rows = if self.lines.is_empty()
            && lo == 0
            && !self.deferred_first
            && line_count <= HL_OPEN_FIRST_SYNC_WARM_MAX_DOC
        {
            window_rows
                .saturating_mul(2)
                .min(EXTEND_SYNC_BUDGET_ROWS)
        } else {
            0
        };
        // 空缓存首窗被延后的「分片补色」只跳过**首次**建缓存的预热（分片切片逐帧按预算，
        // 无需额外预热）；建完后即清标，此后 `full_reparse` 恢复既有行为。
        self.deferred_first = false;
        // 末真实行：`line_count - 1` 为幻影空行（尾换行 → 该行长 0）则减一，否则即末行。
        let last_real = if line_count > 1 && buffer.line_len(line_count - 1) == 0 {
            line_count.saturating_sub(2)
        } else {
            line_count.saturating_sub(1)
        };
        // 预热同样受解析字节预算约束（Extreme opaque 行计 0）：避免小文档/少行窗口里
        // Long 行密集时预热一次性同步解析数百 KiB。
        if warm_rows > 0 {
            let cap_end = requested_hi
                .saturating_add(warm_rows)
                .min(line_count.saturating_sub(1));
            let mut allowed = 0usize;
            let mut bytes = 0usize;
            for row in (requested_hi.saturating_add(1))..=cap_end {
                let len = buffer.line_len(row);
                let add = if LinePolicy::is_extreme(len) { 0 } else { len };
                if add > 0 && bytes.saturating_add(add) > EXTEND_SYNC_BUDGET_BYTES {
                    break;
                }
                bytes = bytes.saturating_add(add);
                allowed += 1;
            }
            warm_rows = allowed;
        }
        let warm_ceiling = last_real.max(requested_hi);
        let hi = requested_hi.saturating_add(warm_rows).min(warm_ceiling);
        let mut lines: Vec<Vec<(Range<usize>, Hsla)>> = Vec::with_capacity(hi - start + 1);
        let mut saves: Vec<ParseState> = Vec::with_capacity(hi - start + 1);
        let mut revs: Vec<u64> = Vec::with_capacity(hi - start + 1);
        let Some(syntax) = self.syntax else {
            // 无语法（.txt 等）：每行填空样式即可，但必须同步 push 一个「纯文本解析器」
            // 占位保存点，恢复 `saves.len() == lines.len()` 不变量——否则深跳触发容量
            // 收缩 `saves.drain(..drop)` 会越界 panic（syntax 为 None 时 `extend_down`
            // /`reparse_after_edit` 都早退，占位保存点只用于对齐、从不被读取）。
            let plain = syntax_set().find_syntax_plain_text();
            let fresh = ParseState::new(plain);
            for _ in start..=hi {
                lines.push(Vec::new());
                saves.push(fresh.clone());
                // 无语法行样式恒为空（与行内容无关）：用固定修订 1，编辑未受影响行仍可
                // 跨编辑复用样式/行缓存（行键本身已含行内容修订）。
                revs.push(1);
            }
            self.lines = lines;
            self.saves = saves;
            self.line_revs = revs;
            self.bump_style_epoch();
            self.base = start;
            self.gated_version = version;
            self.gated_id = buffer.id();
            self.dirty = None;
            self.pending = None;
            self.force_full = false;
            return;
        };

        let dark = self.dark;
        let mut parser = ParseState::new(syntax);
        for row in start..=hi {
            let rev = self.alloc_line_rev();
            // Extreme opaque 行：不调用 syntect，产出空样式（视为最终结果/可缓存），并把
            // 解析状态重置为全新 `ParseState` 作为**确定性状态屏障**——块注释/多行字符串等
            // 跨行作用域不得从 opaque 行漏进后续行，opaque 行也不会继承前文作用域。
            if row_is_opaque(buffer, row) {
                lines.push(Vec::new());
                parser = ParseState::new(syntax);
                saves.push(parser.clone());
                revs.push(rev);
                continue;
            }
            let text = buffer.line_text(row);
            let mut runs: Vec<(Range<usize>, Hsla)> = Vec::new();
            self.parse_line(&mut parser, text.as_ref(), &mut runs, dark);
            lines.push(runs);
            saves.push(parser.clone());
            revs.push(rev);
        }
        self.lines = lines;
        self.saves = saves;
        self.line_revs = revs;
        self.bump_style_epoch();
        self.base = start;
        self.gated_version = version;
        self.gated_id = buffer.id();
        self.dirty = None;
        self.pending = None;
        self.force_full = false;
    }

    /// 向下扩展缓存到 `hi`（内容未变、滚动下移路径）：从最后一个保存点继续解析，
    /// 只新增行。`from` = 下一个待解析逻辑行（`== base + lines.len()`）。
    fn extend_down(&mut self, buffer: &Buffer, from: usize, hi: usize) {
        let Some(syntax) = self.syntax else {
            return;
        };
        let dark = self.dark;
        let mut parser = self
            .saves
            .last()
            .cloned()
            .unwrap_or_else(|| ParseState::new(syntax));
        let mut appended = false;
        for row in from..=hi {
            let rev = self.alloc_line_rev();
            // Extreme opaque 行：空样式 + 状态屏障（重置为全新 `ParseState`），保存点与
            // `full_reparse` 一致（`saves[i]` = 解析完该行后的状态，此处即全新状态）。
            if row_is_opaque(buffer, row) {
                self.lines.push(Vec::new());
                parser = ParseState::new(syntax);
                self.saves.push(parser.clone());
                self.line_revs.push(rev);
                appended = true;
                continue;
            }
            let text = buffer.line_text(row);
            let mut runs: Vec<(Range<usize>, Hsla)> = Vec::new();
            self.parse_line(&mut parser, text.as_ref(), &mut runs, dark);
            self.lines.push(runs);
            self.saves.push(parser.clone());
            self.line_revs.push(rev);
            appended = true;
        }
        if appended {
            // 只推进已有行之外的尾部新行（已有行修订不变 → 视图层分片补色可复用旧行）。
            self.bump_style_epoch();
        }
    }

    /// 编辑后的局部重解析：从 `reenter` 恢复编辑前保存点，重解析到 `hi`，并在
    /// 「已越过编辑新文本跨（`r+1 ≥ tail_new`）且本行样式 + 解析状态与旧缓存位移
    /// 对应行一致」处收敛（提前终止，尾部行从旧缓存按位移复制）。
    ///
    /// - `min_row`：编辑前最小受影响行；`tail_new`：当前坐标下首尾行；`delta`：净行增量。
    /// - 新行 `r` → 旧缓存行 `shift(r)`：`r < min_row` 恒等（未变区），否则 `r − delta`
    ///   （尾部，内容同位移旧行）。
    /// - 收敛是**充分**的：编辑跨已全重解析（`r+1 ≥ tail_new`）⇒ 其下全是内容未变的
    ///   尾部行；本行与旧缓存一致 ⇒ 同解析器 + 相同后续行 → 输出逐行确定，故下方不变。
    /// - **全部守卫（`mem::take` 之前先验证）**：增量需逐行跨越整段才能到窗口（编辑点
    ///   远离 `lo`）、收敛判据不可达（最早可判定行越出 `hi` / `shift` 越出旧缓存）、
    ///   重解析行数/字节超单帧预算、或旧缓存不变量/恢复保存点缺失时**放弃增量**，
    ///   返回 false 让上层落 D 有界重锚——否则一直重解析到 `hi`（整篇替换下 hi = 全档底，
    ///   find 全部替换真机卡死根因）。
    /// - `lo`：当前请求可视窗顶（P1-C 起保留签名兼容；单帧成本由扫描行/字节双门
    ///   约束，不再按与 `reenter` 的距离另设门槛）。
    ///
    /// **状态不变式**：返回 false 时缓存三段（`lines`/`saves`/`line_revs`）与 `base`/
    /// `gated_version`/`dirty`/`style_epoch` 必须原样保持（上层会落 D 重解析）。因此
    /// 所有失败守卫都在 `mem::take` 之前；`take` 之后没有早退/归还缓存分支——尾部
    /// 越界行改为续解析（受单帧行数/字节预算约束）。
    fn reparse_after_edit(
        &mut self,
        buffer: &Buffer,
        lo: usize,
        reenter: usize,
        hi: usize,
        min_row: usize,
        tail_new: usize,
        delta: i64,
    ) -> bool {
        let Some(syntax) = self.syntax else {
            return false;
        };
        // 防御预检：请求窗底 `hi` 越出当前 buffer 行数（生产由 `highlight_window_impl`
        // clamp 到 `line_count-1`；直接调用/异常路径）→ 直接放弃，缓存原样保留且不越界
        // 读取 buffer。
        if hi >= buffer.line_count() {
            return false;
        }
        // 守卫 1（P1-C 收紧）：编辑点远离开口请求窗时不再单独用 `|lo−reenter|` 判距
        // ——下方「扫描跨度 `hi−reenter+1 ≤ 行预算`」已约束单帧成本；且 `r_first > hi`
        // 守卫会拒绝编辑点在请求窗之下的情况（`HI < min_row` 的未变前缀窗由
        // `prepare_window` 早退直接命中旧缓存，不改 dirty）。
        let _ = lo;
        // 守卫 2：收敛判据不可达。最早可能触发收敛判定的行（`r+1 ≥ tail_new` 的最早
        // `r`）若已越出请求窗底 `hi`（循环走完 `reenter..=hi` 也到不了判定 → 恒不收敛，
        // 白逐行解析整段）；或该行经 `shift` 已越出旧缓存上界（`shift` 对 `r ≥ min_row`
        // 单调不减 → 后行只更远 → 恒不收敛）。任中命中即 return false，避免逐行解析到
        // `hi`（整篇替换下 hi = 全档底 = 142s 卡死，探针 507.8×）。
        let old_base = self.base;
        let old_len = self.lines.len();
        // 旧缓存不变量：三段逐行同步。破坏时直接放弃（不 take，状态不动）。
        if self.saves.len() != old_len || self.line_revs.len() != old_len {
            return false;
        }
        let r_first = reenter.max(tail_new.saturating_sub(1));
        if r_first > hi {
            return false;
        }
        let shift_r_first = if r_first < min_row {
            r_first as i64
        } else {
            r_first as i64 - delta
        };
        if shift_r_first >= old_base as i64 + old_len as i64 {
            return false;
        }
        // 恢复保存点的可达性守卫（在 `mem::take` 之前预检）：`reenter == base` 用全新
        // ParseState；否则需 `old_saves[reenter - 1 - base]` 存在（reenter ≥ base 且不越过
        // 旧缓存上界）。
        let save_idx = if reenter == old_base {
            None
        } else {
            if reenter < old_base {
                return false;
            }
            let idx = reenter - 1 - old_base;
            if idx >= old_len {
                return false;
            }
            Some(idx)
        };
        // 行数守卫 + 字节守卫：增量将扫描 `reenter..=hi`；行数超编辑预算（远窗/空白行
        // 长跨度）或可解析行字节超预算（Long 行密集）都放弃增量，让上层落 D 有界重锚
        // （O(窗口+回看)）。Extreme opaque 行计 0 字节（不进入 syntect）。
        if hi.saturating_sub(reenter).saturating_add(1) > EDIT_SYNC_BUDGET_ROWS {
            return false;
        }
        let edit_bytes = parse_bytes_in_window(
            buffer,
            reenter,
            hi,
            EDIT_SYNC_BUDGET_BYTES,
            EDIT_SYNC_BUDGET_ROWS,
        );
        if edit_bytes > EDIT_SYNC_BUDGET_BYTES {
            return false;
        }

        let dark = self.dark;
        // 整体取出旧缓存（重建期间不能借用 self）。以下任何早退须先归还。
        let old_lines = std::mem::take(&mut self.lines);
        let old_saves = std::mem::take(&mut self.saves);
        let old_line_revs = std::mem::take(&mut self.line_revs);

        // 恢复 `reenter` 前一行的解析状态（reenter == base → 全新状态；save_idx 已预检）。
        let mut parser = match save_idx {
            Some(idx) => old_saves[idx].clone(),
            None => ParseState::new(syntax),
        };

        // 编辑线之前（未受影响）部分直接沿用旧缓存。
        let prefix = (reenter - old_base).min(old_len);
        let mut lines: Vec<Vec<(Range<usize>, Hsla)>> = old_lines[..prefix].to_vec();
        let mut saves: Vec<ParseState> = old_saves[..prefix].to_vec();
        let mut revs: Vec<u64> = old_line_revs[..prefix.min(old_line_revs.len())].to_vec();

        // 新行 r → 旧缓存行（恒等 / 位移）。
        let shift = |r: usize| -> i64 {
            if r < min_row {
                r as i64
            } else {
                r as i64 - delta
            }
        };

        let mut r = reenter;
        let mut converged_at = None;
        while r <= hi {
            let rev_new = self.alloc_line_rev();
            // Extreme opaque 行：不调用 syntect（空样式）+ 状态屏障（重置为全新
            // `ParseState`）；收敛比较用同一空样式/全新保存点口径，旧缓存同源。
            let (style, save) = if row_is_opaque(buffer, r) {
                parser = ParseState::new(syntax);
                (Vec::new(), parser.clone())
            } else {
                let text = buffer.line_text(r);
                let mut style: Vec<(Range<usize>, Hsla)> = Vec::new();
                self.parse_line(&mut parser, text.as_ref(), &mut style, dark);
                (style, parser.clone())
            };
            let idx = r - old_base;
            // 收敛判定：编辑新文本跨已全重解析，且本行与旧缓存位移对应行一致。
            let mut converged_oi = None;
            if r + 1 >= tail_new {
                let or = shift(r);
                if or >= old_base as i64 && (or as usize) - old_base < old_len {
                    let oi = (or as usize) - old_base;
                    if style == old_lines[oi] && save == old_saves[oi] {
                        converged_oi = Some(oi);
                    }
                }
            }
            // 收敛行样式/解析状态都与旧行一致 → 沿用旧行修订（未变化行复用行样式存储）。
            let rev = match converged_oi {
                Some(oi) if oi < old_line_revs.len() => old_line_revs[oi],
                _ => rev_new,
            };
            if idx == lines.len() {
                lines.push(style);
                saves.push(save);
                revs.push(rev);
            } else if idx < lines.len() {
                lines[idx] = style;
                saves[idx] = save;
                if idx < revs.len() {
                    revs[idx] = rev;
                }
            }
            if converged_oi.is_some() {
                converged_at = Some(r);
                break;
            }
            r += 1;
        }

        // 收敛 → 尾部（r+1..=hi）优先从旧缓存按位移复制（内容与解析状态都没变）。
        // 删除类编辑（`delta < 0`）会把窗口底若干尾部行映射到旧缓存上界之外（旧缓存
        // 只铺到上一次请求的 `hi`；新行 `rr` 对应旧行 `rr − delta` 恰超出旧缓存尾）：
        // 这些行内容仍是未变尾部，沿用收敛行/上一复制行的解析状态续解析即可（受单帧
        // 行数/字节预算约束）——不得因「映射越界」把整个增量作废落回 full_reparse
        // （首次删换行合并两行只剩 1 行尾部续解析，而旧实现整窗重解析是 debug 大档
        // ~150ms 根因）。
        if let Some(cr) = converged_at {
            // 最近一次有效复制行的旧缓存下标；首次越界时据此恢复连续解析状态
            // （循环跳出时 `parser` 停在收敛行 `cr`，中间若复制过旧行需对准最后一行）。
            let mut parser_src: Option<usize> = None;
            for rr in (cr + 1)..=hi {
                let or = shift(rr);
                let oi = if or >= old_base as i64 {
                    let rel = (or as usize) - old_base;
                    (rel < old_len).then_some(rel)
                } else {
                    None
                };
                if let Some(oi) = oi {
                    lines.push(old_lines[oi].clone());
                    saves.push(old_saves[oi].clone());
                    if let Some(&old_rev) = old_line_revs.get(oi) {
                        revs.push(old_rev);
                    } else {
                        revs.push(self.alloc_line_rev());
                    }
                    parser_src = Some(oi);
                    continue;
                }
                // 映射越出旧缓存尾/头的尾部行：继续用当前解析状态解析（与主循环同款
                // opaque 状态屏障与行修订分配），结果确定且预算已由上方守卫覆盖。
                if let Some(last_oi) = parser_src.take() {
                    parser = old_saves[last_oi].clone();
                }
                let rev_new = self.alloc_line_rev();
                let (style, save) = if row_is_opaque(buffer, rr) {
                    parser = ParseState::new(syntax);
                    (Vec::new(), parser.clone())
                } else {
                    let text = buffer.line_text(rr);
                    let mut style: Vec<(Range<usize>, Hsla)> = Vec::new();
                    self.parse_line(&mut parser, text.as_ref(), &mut style, dark);
                    (style, parser.clone())
                };
                lines.push(style);
                saves.push(save);
                revs.push(rev_new);
            }
        }

        self.lines = lines;
        self.saves = saves;
        self.line_revs = revs;
        self.bump_style_epoch();
        // base 保持 old_base（前缀沿用，切片仍对齐）。
        true
    }

    fn parse_line(
        &mut self,
        parser: &mut ParseState,
        text: &str,
        out: &mut Vec<(Range<usize>, Hsla)>,
        dark: bool,
    ) {
        // 防御护栏：Extreme opaque 行绝不进入 syntect（调用方顺序循环应先按行策略跳过并
        // 重置 parser；此处兜底防任何路径漏判把巨型行送进 `parse_line`）。
        if LinePolicy::is_extreme(text.len()) {
            out.clear();
            return;
        }
        self.test_syntect_parse_count += 1;
        let Ok(operations) = parser.parse_line(text, syntax_set()) else {
            return;
        };
        let mut active: Vec<Scope> = Vec::new();
        let mut cursor = 0usize;
        let line_len = text.len();
        let paint = |cache: &mut HashMap<Scope, Option<&'static str>>,
                     active: &[Scope],
                     from: usize,
                     to: usize,
                     out: &mut Vec<(Range<usize>, Hsla)>| {
            if to <= from {
                return;
            }
            let name = active
                .iter()
                .rev()
                .find_map(|scope| semantic_name_cached(cache, *scope));
            if let Some(name) = name
                && let Some(color) = name_color(name, dark) {
                    out.push((from..to, color));
                }
        };
        for (index, operation) in operations {
            if cursor < index {
                paint(&mut self.semantic_names, &active, cursor, index, out);
            }
            self.apply_op(&mut active, &operation);
            cursor = index;
        }
        if cursor < line_len {
            paint(&mut self.semantic_names, &active, cursor, line_len, out);
        }
    }

    fn apply_op(&self, active: &mut Vec<Scope>, op: &ScopeStackOp) {
        match op {
            ScopeStackOp::Push(scope) => active.push(*scope),
            ScopeStackOp::Pop(count) => {
                if *count >= active.len() {
                    active.clear();
                } else {
                    active.truncate(active.len() - *count);
                }
            }
            ScopeStackOp::Clear(_) | ScopeStackOp::Restore => active.clear(),
            ScopeStackOp::Noop => {}
        }
    }
}

impl Default for Highlighter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syntax::SemanticStyleResolver;

    /// 真文件诊断（`#[ignore]`，仅本机）：量化「大 .rs 打开 EOF 换装时刻」在 UI 线程的
    /// 各段成本——`.txt` 全绿后用户反馈 `.rs` 仍「卡一下」，定位到换装后**首帧**要同步
    /// 做一次整窗 syntect 重解析（`reset_document` → `highlighter.invalidate()` →
    /// `highlight_window` 空缓存 → `full_reparse` O(窗口+回看)），.txt 无语法此段≈0。
    /// P4 后改 keep-identity 换装（保留 Buffer id + `tail_append`），换装前挂载首块已解析
    /// 的顶部窗口被 A0 门控跨版本复用 → 换装帧零重解析。
    /// 本测试在真实 `大文档测试126MB.rs`（329 万行）上对拍：
    /// - before = 全新 Highlighter（旧换装＝作废缓存）整窗(0..400)解析的 min/med；
    /// - after  = 挂载首块解析后经 keep-identity 换装，同一窗口再次请求的耗时（应≈0 命中）。
    /// 顺带对照 ropey `len_lines`/`len_chars`（换装计数）是否 O(log n)。
    /// 跑法：`cargo test -p editor highlight::bench_real_rs_swap_window -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_real_rs_swap_window() {
        let path = std::env::var("BENCH_RS_FILE").unwrap_or_else(|_| {
            r"E:\Rust\gpui-editor\target\大文档测试126MB.rs".to_string()
        });
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("SKIP: missing {path} ({e})");
                return;
            }
        };
        let rope = ropey::Rope::from_str(&src);
        use crate::editor::rope_ext::RopeExt as _;
        let lines = rope.lines_len();
        let chars = rope.len_chars();
        eprintln!("[BENCH] 126MB.rs lines_len={lines} len_chars={chars}（O(log n) ≤ 微秒级）");
        let n = lines.min(400);
        // 挂载首块：取全文首 256KB（与 OPEN_FIRST_CHUNK_BYTES 同量级）。
        let head_bytes = src.as_bytes().get(..256 * 1024).unwrap_or(src.as_bytes()).len();
        let head_off = src.floor_char_boundary(head_bytes);
        let head_src = &src[..head_off];
        let mut buffer = Buffer::from_parts(ropey::Rope::from_str(head_src), 0, Default::default());
        fn eval(hl: &mut Highlighter, buffer: &Buffer, n: usize) -> f32 {
            let t0 = std::time::Instant::now();
            let win = hl.highlight_window(buffer, 0, n - 1, 16);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(win.len());
            ms as f32
        }
        // before：旧换装（新 Highlighter = 缓存作废后整窗重解析）×5。
        let mut t_before = Vec::new();
        for _ in 0..5 {
            let mut hl = Highlighter::new();
            hl.set_language(Some("rust"));
            t_before.push(eval(&mut hl, &buffer, n));
        }
        // after：挂载期首窗解析一次，经 keep-identity 换装后同一窗口再请求 ×5 → 命中。
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        eval(&mut hl, &buffer, n); // 挂载期首窗整窗解析（预热）
        let tail_row = buffer.line_count();
        buffer.replace_text_keep_id(ropey::Rope::from_str(&src), 0, Default::default(), tail_row);
        let mut t_after = Vec::new();
        for _ in 0..5 {
            t_after.push(eval(&mut hl, &buffer, n));
        }
        t_before.sort_by(|a, b| a.partial_cmp(b).unwrap());
        t_after.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "[BENCH] 首窗 0..{n} 行 syntect——before(旧换装整窗重解析) min/med: {:.2}/{:.2} ms | after(keep-identity 换装→缓存命中) med: {:.2} ms | 提速 {:.0}x",
            t_before[0],
            t_before[t_before.len() / 2],
            t_after[t_after.len() / 2],
            t_before[t_before.len() / 2] / t_after[t_after.len() / 2].max(1e-6),
        );
        let _ = &mut buffer;
    }

    /// P4 回归：大文档打开「整篇换装」用 keep-identity（保留 Buffer id + `tail_append`）
    /// 后，高亮器 A0 门控跨版本复用挂载期窗口缓存——换装前后对同一顶部窗口的请求不再
    /// 整窗重解析（大 `.rs` 首窗 syntect ~620ms debug 的「打开会卡一下」根因）。
    /// 断言：换装后 `test_reparse_count` 不因此 +1，且顶部窗口颜色与挂载期逐位一致。
    #[test]
    fn keep_identity_swap_reuses_window_cache() {
        let head = (0..400)
            .map(|i| format!("fn foo_{i}() {{ let x = {i}; x * 2 }} // c{i}\n"))
            .collect::<String>();
        let tail = (400..2_000)
            .map(|i| format!("fn bar_{i}() {{ /* {i} */ }}\n"))
            .collect::<String>();
        let full_text = format!("{head}{tail}");
        let mut buffer = Buffer::from_parts(ropey::Rope::from_str(&head), 0, Default::default());
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 挂载期首帧：整窗重解析（count=1）且顶部窗口带真颜色。
        let runs = hl.highlight_window(&buffer, 0, 100, 16).to_vec();
        assert_eq!(hl.test_reparse_count(), 1, "挂载期首窗应整窗重解析 1 次");
        let color_segments = runs.iter().flatten().count();
        assert!(color_segments > 0, "挂载期顶部窗口应有语法颜色段");
        // 整篇换装（keep-identity）：全文 Rope + 版本 +1 + tail_append（起点=挂载首块行数）。
        let tail_row = buffer.line_count();
        buffer.replace_text_keep_id(
            ropey::Rope::from_str(&full_text),
            0,
            Default::default(),
            tail_row,
        );
        assert!(tail_row >= 400, "挂载首块行数应 ≥400：{tail_row}");
        // 换装后同一顶部窗口：A0 门控 → 命中缓存，零重解析。
        let runs2 = hl.highlight_window(&buffer, 0, 100, 16).to_vec();
        assert_eq!(
            hl.test_reparse_count(),
            1,
            "换装不应触发顶部窗口整窗重解析（A0 门控跨版本复用缓存）"
        );
        assert_eq!(
            runs2.iter().flatten().count(),
            color_segments,
            "换装后顶部窗口颜色应与挂载期一致"
        );
    }

    /// P6 判别修复：大档「find 全部替换」后编辑点（`min_row`/`reenter`）仍在文档头、
    /// 视口却被 `reveal_caret()` 跳到文档末尾 → `reparse_after_edit` 从首行逐行解析到
    /// 文档底且**永不收敛**（最早可判定行 `shift(r_first)` 已越出旧缓存上界）→ find
    /// 全部替换真机卡死根因（探针 `tests/find_replace_probe.rs::probe_replace_all_highlight_swap_anchor`：
    /// 现行编辑增量 142069ms vs 有界重锚 280ms，507.8×）。
    /// 修复：`reparse_after_edit` 加两守卫（编辑点远离请求窗口 / 收敛判据不可达）任中
    /// 命中即 return false → 上层落 D 有界重锚（O(窗口+回看)，约 280ms）。
    /// **判别式（K201）：撤掉守卫 = 红**——整篇替换后请求文档底部窗口，走了旧增量
    /// 路径（`test_reparse_count` 不 +1 = 1）且缓存撑成近似全档（≈整档行数，越界）；
    /// 带守卫走增量被否决 → D 整段重解析（计数 +1 = 2）、缓存有界（≤窗口+回看+余量）。
    #[test]
    fn replace_all_jump_to_end_bounded_reanchor_not_full_scan() {
        // ~300 行 rust；前几行含跨行块注释/多行字符串（接近真实换装内容形态）。
        let head = "\
// 开头块注释
/* 跨行块注释
   line2 */
static _S: &str = \"多行
字符串\";
";
        let body = (0..293)
            .map(|i| format!("fn f_{i}() {{ let t = \"x{i}\"; /* c{i} */ t }}\n"))
            .collect::<String>();
        let doc = format!("{head}{body}");
        let mut buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 点前顶部缓存（warm 预热 → 计数 1）。
        let _ = hl.highlight_window(&buffer, 0, 100, 16).to_vec();
        assert_eq!(hl.test_reparse_count(), 1, "顶部缓存应整窗重解析 1 次");
        let old_cache_len = hl.test_cache_len();
        // 模拟整篇替换：首匹配行起始偏移 → 末匹配行后行起始偏移，替换成**同换行数**
        // 文本（净行增量 delta = 0、内容全档改变）——生产 find 全部替换（替换行数相同）。
        let first_row = 2usize;
        let last_row = buffer.line_count() - 2; // ≈ 296（末行幻影空行为 line_count-1）
        let repl_lines = (first_row..=last_row)
            .map(|i| format!("fn g_{i}() {{ let y = {i}; y * 3 }} // rr\n"))
            .collect::<String>();
        buffer.apply_edit(
            buffer.line_start(first_row)..buffer.line_start(last_row + 1),
            &repl_lines,
        );
        debug_assert_eq!(
            repl_lines.matches('\n').count(),
            buffer.line_count() - first_row - 1,
            "替换应保持行数不变（delta=0）"
        );
        // 生产 dirty 口径（document.rs:869）：tail_new = min_row + insert_rows。
        let insert_rows = 1 + repl_lines.matches('\n').count();
        let tail_new = first_row.saturating_add(insert_rows);
        hl.set_dirty(Some((first_row, tail_new, 0)));
        // 请求文档底部窗口（视口跳到文档末尾）。lo 取「缓存底 −116 行」而非最边缘，
        // 让旧顶部缓存在 `prepare_window` 容量自愈阈值之下（`lines.len() ≤ 2×needed`），
        // 否则自愈先把 base 顶到 `min_row` 之上、B 分支不可达 → 测不到守卫（假绿）。
        let lo = buffer.line_count() - 116;
        let hi = buffer.line_count() - 1;
        let _ = hl.highlight_window(&buffer, lo, hi, 16).to_vec();
        // 判别：带守卫 → D 有界重锚（计数 +1）且缓存有界（绝不为 ≈全档）。
        assert_eq!(
            hl.test_reparse_count(),
            2,
            "整篇替换后跳底应落 D 整段重解析（计数 +1；撤守卫走增量则仍为 1 → 红）"
        );
        let bound = (hi - lo + 1).saturating_add(16).saturating_add(8);
        assert!(
            hl.test_cache_len() <= bound,
            "跳底后缓存应有界（≤ 窗口+回看+余量 {bound}，实际 {}，旧缓存 {}，全档 {}）",
            hl.test_cache_len(),
            old_cache_len,
            buffer.line_count()
        );
    }

    /// P6 对照组（防过度修复回归正常小编辑）：同 hl 建缓存后普通单行编辑（编辑点在
    /// 窗口内、收敛可达）→ 编辑增量仍走增量路径（`test_reparse_count` **不**因此 +1），
    /// 两守卫不得误伤小编辑。若此处误触发说明守卫太宽，需精修边界。
    #[test]
    fn small_edit_still_uses_incremental_path() {
        let doc = (0..300)
            .map(|i| format!("fn f_{i}() {{ let t = \"x{i}\"; t }}\n"))
            .collect::<String>();
        let mut buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&buffer, 0, 100, 16).to_vec();
        assert_eq!(hl.test_reparse_count(), 1, "顶部缓存应整窗重解析 1 次");
        // 单行编辑（第 5 行，同换行数 → delta=0），编辑点在窗口内、收敛可达。
        let row = 5usize;
        buffer.apply_edit(buffer.line_start(row)..buffer.line_start(row + 1), "fn changed() {}\n");
        hl.set_dirty(Some((row, row + 1, 0)));
        let runs = hl.highlight_window(&buffer, 0, 100, 16).to_vec();
        assert_eq!(
            hl.test_reparse_count(),
            1,
            "小编辑应仍走编辑增量（计数不 +1）——守卫不得误伤"
        );
        assert_eq!(runs.len(), 101, "窗口行数不变");
    }

    /// P5 回归：大 `.rs` 打开首帧不再整窗同步解析（"先空白→才加载"根因）。空缓存 +
    /// 大首窗 → `accept_deferred` 应**延后**（返回 false、不置 pending，避免下一帧
    /// settle 整窗重锚），且分片补色的首切片只解析 ≤`HL_OPEN_FIRST_SYNC_MAX_ROWS` 行
    /// （跳过 160 行预热）——首帧先出纯文本、颜色逐帧补，整窗解析不再一帧几百 ms 冻结。
    #[test]
    fn large_doc_first_frame_defers_and_bounded() {
        let body = (0..500)
            .map(|i| format!("fn f_{i}() {{ let x = {i}; x }} // c{i}\n"))
            .collect::<String>();
        let buffer = Buffer::from_parts(ropey::Rope::from_str(&body), 0, Default::default());
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 大首窗（200 行 > 48）→ 延后分片补色；不置 pending（防 settle 整窗重锚）。
        assert!(
            !hl.accept_deferred(&buffer, 0, 199, 16),
            "大文档首帧应延后分片补色（不整窗同步解析）"
        );
        assert!(hl.pending().is_none(), "延后首窗不得置 pending");
        // 分片补色首切片：只解析 32 行（无预热），首帧帧成本 O(32) 非 O(200+)。
        let slice = hl.highlight_window(&buffer, 0, 31, 16);
        assert_eq!(slice.len(), 32, "首切片应对齐 32 行");
        assert!(
            hl.test_cache_len() <= 48,
            "首切片缓存应受限（无预热，实际 {} 行）",
            hl.test_cache_len()
        );
        // 小首窗（≤ 48 行）仍同步整窗上色（首屏即全彩、解析快）。
        let mut small = Highlighter::new();
        small.set_language(Some("rust"));
        assert!(
            small.accept_deferred(&buffer, 0, 30, 16),
            "小首窗应保持同步整窗上色"
        );
        // txt（无语法）恒同步（填空==0ms）。
        let mut txt = Highlighter::new();
        assert!(
            txt.accept_deferred(&buffer, 0, 199, 16),
            "txt 无语法应同步"
        );
    }

    /// P1 回归：`settle_pending` 未 clamp hi（highlight.rs:550-558）——大文档滚动登记
    /// 的 pending 窗口在 Buffer 被换成小文档后仍按陈旧 hi 重锚，把缓存撑到远超当前
    /// line_count 的占位行（base+lines 越出 buffer 行数）。修复后 clamp 到当前 buffer
    /// 行数，缓存不再越界。
    #[test]
    fn settle_pending_clamps_stale_window_to_shrunk_buffer() {
        let big = Buffer::new(
            (0..2000)
                .map(|i| format!("fn f_{i}() {{ /* c{i} */ }}\n"))
                .collect::<String>(),
        );
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 先给大文档建缓存（顶部 0..100），再登记一个缓存外大缺口的 pending。
        let _ = hl.highlight_window(&big, 0, 100, 16).to_vec();
        assert!(
            !hl.accept_deferred(&big, 0, 1999, 16),
            "缓存外大缺口应登记 pending（延后有界重锚）"
        );
        // Buffer 换成只有 4 行的小文档（行数远小于 pending 的 hi=1999）。
        let small = Buffer::new("fn a() {}\nfn b() {}\nfn c() {}\n");
        assert!(
            hl.settle_pending(&small),
            "settle 应补齐（clamp 到当前 buffer 行数后）"
        );
        assert!(
            hl.base().saturating_add(hl.test_cache_len()) <= small.line_count(),
            "settle 后缓存不得超出当前 buffer 行数（base={} len={} line_count={}）",
            hl.base(),
            hl.test_cache_len(),
            small.line_count()
        );
    }

    /// 单源色板对拍：编辑器 `name_color` 必须与 syntax GitHubTheme 同 scope 色完全一致
    /// （此前两套内嵌色板数值漂移，如 comment 浅色 0x6e7781 vs 官方 0x6a737d；
    /// 统一后 editor 碱色 == syntax 碱色锁死）。
    ///
    /// `variable`/`punctuation` 特意参与同一恒等式：GitHubTheme 对二者返回 **None**
    /// （未设色 → 沿用外层文字色，见 syntax::resolve_line_styles_with 的 doctrine），
    /// 编辑器放行 None 后 token 落在主题文字色（`colors.fg`）——与 WYSIWYG 代码块对
    /// 无样式段的行为逐像素一致。若未来 syntax 给它们配了色，编辑器必须同步跟上，
    /// 此断言即护栏。
    #[test]
    fn editor_colors_match_syntax_github_theme() {
        let names = [
            "comment",
            "string",
            "string.escape",
            "number",
            "boolean",
            "operator",
            "keyword",
            "function",
            "type",
            "tag",
            "attribute",
            "property",
            "constant",
            "preproc",
            "variable",
            "punctuation",
        ];
        for dark in [false, true] {
            let theme = github_theme_cached(dark);
            for &name in &names {
                assert_eq!(
                    name_color(name, dark),
                    theme.style(name).and_then(|s| s.color),
                    "scope {name} dark={dark} 颜色（含 None）应与 syntax GitHubTheme 完全一致"
                );
            }
        }
    }

    /// (a) Extreme 行 opaque：产出空 runs 且绝不调用 syntect parse_line，前后普通行照常着色。
    #[test]
    fn extreme_line_yields_empty_runs_while_neighbors_parse() {
        let huge = format!("let big = \"{}\";", "a".repeat(20_000));
        let doc = format!("let before: u32 = 1;\n{huge}\nlet after: u32 = 2;\n");
        let buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let rows = hl.highlight_window(&buffer, 0, 2, 0).to_vec();
        assert!(!rows[0].is_empty(), "opaque 前行（Normal）应正常着色");
        assert!(rows[1].is_empty(), "Extreme 行应产出空 runs（opaque）");
        assert!(!rows[2].is_empty(), "opaque 后行（Normal）应正常着色");
        assert_eq!(
            hl.test_syntect_parse_count(),
            2,
            "仅解析两条 Normal 行；Extreme 行不得调用 syntect parse_line"
        );
    }

    /// (b) 解析状态屏障：opaque 行开启的跨行构造不得漏进后续普通行；普通行开启的块注释
    /// 在遇到 opaque 行后同样被重置（后续行按全新 ParseState 解析）。
    #[test]
    fn opaque_line_resets_parser_state_barrier() {
        let normal = "let after: u32 = 2;";
        let baseline_buffer = Buffer::new(normal);
        let mut baseline = Highlighter::new();
        baseline.set_language(Some("rust"));
        let expected = baseline.highlight_window(&baseline_buffer, 0, 0, 0).to_vec();

        // 情形 1：opaque 行自身写多行块注释起始 → 状态不得泄漏到下一普通行。
        let opened_on_opaque = format!("/* {}", "x".repeat(20_000));
        let doc1 = format!("{opened_on_opaque}\n{normal}\n");
        let b1 = Buffer::new(&doc1);
        let mut h1 = Highlighter::new();
        h1.set_language(Some("rust"));
        let rows1 = h1.highlight_window(&b1, 0, 1, 0).to_vec();
        assert!(rows1[0].is_empty(), "opaque 行空样式");
        assert_eq!(
            rows1[1], expected[0],
            "opaque 行开启的跨行块注释状态不得漏进后续普通行"
        );

        // 情形 2：普通行正常开启块注释，中间夹 Extreme opaque 行 → opaque 行重置状态，
        // 后一行按全新状态解析（不被前文块注释染色）。
        let doc2 = format!("/* open block\n/* {}\n{normal}\n", "y".repeat(20_000));
        let b2 = Buffer::new(&doc2);
        let mut h2 = Highlighter::new();
        h2.set_language(Some("rust"));
        let rows2 = h2.highlight_window(&b2, 0, 2, 0).to_vec();
        assert!(!rows2[0].is_empty(), "开启块注释的普通行应正常着色");
        assert!(rows2[1].is_empty(), "块内 Extreme 行 opaque 空样式");
        assert_eq!(
            rows2[2], expected[0],
            "opaque 行应将解析状态重置为全新 ParseState，后续行按全新状态解析"
        );
    }

    /// (c) 小行数窗口含 200k 字符行：解析字节超预算时不得走同步整窗解析（accept_deferred
    /// false、不置 pending、零 syntect parse）；纯 Extreme 窗口按空样式廉价覆盖、零 parse，
    /// 且缓存视为已覆盖（后续 accept_deferred 命中快速路径）。
    #[test]
    fn huge_line_window_not_sync_parsed_and_no_syntect_parse() {
        let huge = "a".repeat(200_000);
        let long = format!("// {}", "b".repeat(10_000)); // Long（>4096 且 ≤16384）
        let doc = format!(
            "{huge}\n{long}\n{long}\n{long}\n{long}\n{long}\n{long}\n{long}\n"
        );
        let buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        assert!(
            !hl.accept_deferred(&buffer, 0, 7, 0),
            "8 行窗口但 Long 行解析字节超 64 KiB 预算 → 不得同步整窗解析"
        );
        assert_eq!(hl.pending(), None, "首窗延后走分片补色、不登记 pending");
        assert_eq!(
            hl.test_syntect_parse_count(),
            0,
            "延后判定本身不得触发 syntect 解析"
        );

        let only_huge = "c".repeat(200_000);
        let b_big = Buffer::new(&only_huge);
        let mut h_big = Highlighter::new();
        h_big.set_language(Some("rust"));
        let _ = h_big.accept_deferred(&b_big, 0, 0, 0);
        let rows = h_big.highlight_window(&b_big, 0, 0, 0).to_vec();
        assert_eq!(rows.len(), 1, "窗口应对齐单行");
        assert!(rows[0].is_empty(), "Extreme 行应返回空 runs（ready/opaque）");
        assert_eq!(
            h_big.test_syntect_parse_count(),
            0,
            "Extreme 行绝不调用 syntect parse_line"
        );
        assert!(
            h_big.accept_deferred(&b_big, 0, 0, 0),
            "Extreme 行空样式是最终结果 → 缓存应视为已覆盖（accept_deferred 快速路径）"
        );
        assert_eq!(
            h_big.test_syntect_parse_count(),
            0,
            "缓存覆盖命中也不得触发解析"
        );
    }

    /// 回归：`reparse_after_edit` 的失败守卫（`hi` 越界预检 / 恢复保存点缺失）返回 false
    /// 时必须原样保留旧缓存（lines/saves/line_revs/base/style_epoch），绝不能把三段缓存
    /// take 走后空着返回（旧实现会让 base 指向空缓存，且上层若未落 D 会直接空样式）。
    #[test]
    fn reparse_after_edit_failed_guards_leave_cache_intact() {
        let doc = (0..300)
            .map(|i| format!("fn f_{i}() {{ let x = {i}; }}\n"))
            .collect::<String>();
        let mut buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&buffer, 0, 80, 0).to_vec();
        let old_len = hl.test_cache_len();
        let old_base = hl.base();
        assert!(
            old_len >= EXTEND_SYNC_BUDGET_ROWS,
            "应已建起顶部缓存（恢复预热后含 160 行预解析，实际 {old_len} 行）"
        );
        let snapshot_state = |hl: &Highlighter| -> (usize, usize, u64, Vec<Option<u64>>, usize) {
            (
                hl.test_cache_len(),
                hl.base(),
                hl.style_epoch(),
                (0..hl.test_cache_len())
                    .map(|r| hl.line_style_rev(r))
                    .collect(),
                hl.test_saves_len(),
            )
        };
        let before = snapshot_state(&hl);

        // 场景 A：请求窗底 `hi` 越出当前 buffer 行数 → `take` 之前的越界预检直接拒绝，
        // 不得越界读 buffer 也不得破坏缓存。
        let row = 5usize;
        buffer.apply_edit(
            buffer.line_start(row)..buffer.line_start(row + 1),
            "fn changed() { let y = 9; }\n",
        );
        let out_of_range_hi = buffer.line_count();
        let ok = hl.reparse_after_edit(
            &buffer,
            row,
            row,
            out_of_range_hi,
            row,
            row + 1,
            0,
        );
        assert!(!ok, "hi 越出 buffer 行数应放弃增量");
        assert_eq!(snapshot_state(&hl), before, "失败守卫必须保持缓存原样");

        // 场景 B：reenter 越过旧缓存上界（save_idx 缺失）→ take 之前的预检直接拒绝。
        let far_row = old_base + old_len + 2;
        let delta = (far_row as i64) - (old_base as i64 + 1);
        let ok = hl.reparse_after_edit(
            &buffer,
            far_row,
            far_row,
            far_row,
            far_row,
            far_row + 1,
            delta,
        );
        assert!(!ok, "恢复保存点缺失应放弃增量");
        assert_eq!(snapshot_state(&hl), before, "保存点缺失不得破坏缓存");
    }

    /// 回归（红测）：删换行（`delta = -1`）合并两行后，收敛尾部行 `rr = hi` 映射到
    /// 旧缓存上界之外（旧实现归还缓存回落 full_reparse 整窗重解析；第 0 次编辑后的
    /// 缓存被截到请求窗口底 `hi`，故所有删除类编辑都会撞上）。修复后越界尾部行以
    /// 收敛解析状态续解析（受单帧行数/字节预算约束），`test_reparse_count` 不增且输出与
    /// 全新 Highlighter 逐行一致。
    #[test]
    fn delete_newline_tail_beyond_cache_stays_incremental() {
        // > `HL_OPEN_FIRST_SYNC_WARM_MAX_DOC`：首窗不预热，缓存恰为请求窗口 15 行，
        // 与真机大档（同窗口）缓存/尾部映射形态一致。
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let mut b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // P1-C：窗口缩为 15 行（≤ `EDIT_SYNC_BUDGET_ROWS`=160 行编辑预算），
        // 保持「删换行后尾部映射越界旧缓存尾」。
        let _ = hl.highlight_window(&b, 0, 14, 16).to_vec();
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        let len0 = hl.test_cache_len();
        assert_eq!(len0, 15, "大档首窗缓存应为请求窗口 15 行（无预热）");
        // 删除第 10 行行尾换行：行数 -1，尾部整体上移；新行 14 → 旧行 15（越出缓存）。
        let pos = b.line_end(10);
        b.apply_edit(pos..pos + 1, "");
        hl.set_dirty(Some((10, 11, -1)));
        let after: Vec<_> = hl.highlight_window(&b, 0, 14, 16).to_vec();
        assert_eq!(
            hl.test_reparse_count(),
            rep0,
            "删换行尾部映射越界不得回落 full_reparse（旧实现 +1 红）"
        );
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert!(
            parsed <= 6,
            "应仅解析编辑行 + 收敛判定行 + 越界尾部行（实际 {parsed} 行，旧实现 15 行）"
        );
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let now = Buffer::new(&b.to_string());
        let truth_rows: Vec<_> = truth.highlight_window(&now, 0, 14, 16).to_vec();
        assert_eq!(after, truth_rows, "增量输出应与全量解析逐行逐样式一致");
    }

    /// 回归：越界尾部行落在 Extreme opaque 行时必须走「空样式 + 解析状态屏障」。
    /// 旧行 0 开块注释、旧行 15（删换行后新行 14）为 opaque、旧行 16（新行 15）为
    /// 普通代码；旧缓存只铺到旧行 14，故新行 14/15 都在续解析的越界尾部里——若
    /// opaque 分支漏重置 parser，新行 15 会被误染成注释，与 fresh Highlighter oracle 不等。
    #[test]
    fn delete_newline_tail_beyond_cache_parses_opaque_row_and_resets_state() {
        let mut rows: Vec<String> = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        rows[0] = "/* open block\n".to_string();
        // P1-C：旧缓存窗口 [0,14]（15 行）；opaque 放旧行 15（删除后新行 14，越界尾部），
        // 其后旧行 16（新行 15）为普通代码——请求窗 [0,15]（窗口长 16 行，≤
        // `EDIT_SYNC_BUDGET_ROWS`=160）复核 barrier 重置。
        rows[15] = format!("{}\n", "x".repeat(16_385));
        rows[16] = "let after_opaque: u32 = 7;\n".to_string();
        let doc: String = rows.concat();
        let mut b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&b, 0, 14, 16).to_vec();
        assert_eq!(hl.test_cache_len(), 15, "大档首窗缓存应为请求窗口 15 行");
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        // 删第 10 行行尾换行；请求窗扩到 15 → 新行 14/15 映射旧行 15/16（均越界）。
        let pos = b.line_end(10);
        b.apply_edit(pos..pos + 1, "");
        hl.set_dirty(Some((10, 11, -1)));
        let after: Vec<_> = hl.highlight_window(&b, 0, 15, 16).to_vec();
        assert_eq!(
            hl.test_reparse_count(),
            rep0,
            "越界尾部含 opaque 行时仍须增量，不得回落 full_reparse"
        );
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert!(
            parsed <= 6,
            "opaque 行不调 syntect，仅解析编辑行/收敛行/其后普通行（实际 {parsed} 行）"
        );
        assert!(
            after[14].is_empty(),
            "越界尾部 opaque 行（新行 14）必须产出空样式"
        );
        assert!(
            !after[15].is_empty(),
            "opaque 行后的新行 15 必须按重置后的解析状态正常着色"
        );
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let now = Buffer::new(&b.to_string());
        let truth_rows: Vec<_> = truth.highlight_window(&now, 0, 15, 16).to_vec();
        assert_eq!(
            after, truth_rows,
            "opaque 越界续解析应与 fresh Highlighter oracle 逐行逐样式一致"
        );
    }

    /// 回归：`old_base > 0`（滚动后窗口顶部非 0）时删换行尾部越界仍走续解析。
    #[test]
    fn delete_newline_tail_beyond_cache_with_nonzero_base_stays_incremental() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let mut b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // P1-C：窗口缩为 15 行（[100,114]），编辑扫描 reenter110..hi114 =5 行
        // ≤ `EDIT_SYNC_BUDGET_ROWS`=160 预算。
        let _ = hl.highlight_window(&b, 100, 114, 16).to_vec();
        let old_base = hl.base();
        let old_len = hl.test_cache_len();
        assert!(old_base > 0, "窗口顶部非 0 时缓存 base 应 >0（实际 {old_base}）");
        assert_eq!(
            old_len + old_base,
            115,
            "缓存应覆盖到请求窗底 114（base={old_base}, len={old_len}）"
        );
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        // 删第 110 行行尾换行；请求窗底 114 映射旧行 115（越出旧缓存上界）。
        let pos = b.line_end(110);
        b.apply_edit(pos..pos + 1, "");
        hl.set_dirty(Some((110, 111, -1)));
        let after: Vec<_> = hl.highlight_window(&b, 100, 114, 16).to_vec();
        assert_eq!(
            hl.test_reparse_count(),
            rep0,
            "old_base>0 时删换行尾部越界不得回落 full_reparse"
        );
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert!(
            parsed <= 6,
            "应仅解析编辑行 + 收敛判定行 + 越界尾部行（实际 {parsed} 行）"
        );
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let now = Buffer::new(&b.to_string());
        let truth_rows: Vec<_> = truth.highlight_window(&now, 100, 114, 16).to_vec();
        assert_eq!(
            after, truth_rows,
            "old_base>0 增量输出应与 fresh Highlighter oracle 逐行逐样式一致"
        );
    }

    /// 容量自愈裁剪（`prepare_window` 前移 base、drain 顶部旧行）改变缓存覆盖范围 →
    /// 必须推进 `style_epoch`；被丢弃行不再有行修订，保留行仍可读。
    #[test]
    fn cache_trim_bumps_style_epoch_and_updates_coverage() {
        let doc = (0..400)
            .map(|i| format!("fn f_{i}() {{ let x = {i}; }}\n"))
            .collect::<String>();
        let buffer = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&buffer, 0, 120, 16).to_vec();
        let old_len = hl.test_cache_len();
        assert!(old_len > 100, "初始缓存应覆盖窗口+预热（实际 {old_len}）");
        assert_eq!(hl.base(), 0);
        assert!(hl.line_style_rev(0).is_some());
        let epoch_before = hl.style_epoch();
        // 请求靠近顶部的小窗口：缓存行数远超 2×needed+余量 → 触发前移裁剪。
        let _ = hl.highlight_window(&buffer, 100, 110, 0).to_vec();
        assert_eq!(hl.base(), 100, "裁剪后 base 应前移到 100");
        assert!(
            hl.test_cache_len() < old_len,
            "裁剪后缓存行数应减少（{} → {}）",
            old_len,
            hl.test_cache_len()
        );
        assert_eq!(
            hl.style_epoch(),
            epoch_before.wrapping_add(1),
            "缓存覆盖裁剪必须推进 style_epoch"
        );
        assert!(hl.line_style_rev(0).is_none(), "被丢弃行不再在缓存内");
        assert!(hl.line_style_rev(100).is_some(), "保留窗口行仍可读");
    }

    /// S1 红测：上滚小步 `lo < base` 但可见行仍被缓存覆盖时，不得整窗重锚（旧实现
    /// `accept_deferred` false → pending → 下一帧 settle `full_reparse` 计数 +1）；
    /// 顶部 overscan 缺口由下一帧 `fill_top_overscan_bounded` 在行数/字节预算内补齐，
    /// 收敛后与 fresh Highlighter oracle 逐行逐样式一致。
    #[test]
    fn upscroll_visible_covered_skips_reanchor_and_fills_top_bounded() {
        let text: String = (0..60)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 建主缓存 [base=4, 30]（窗口 [20,30] 回看 16）。
        let _ = hl.highlight_window(&b, 20, 30, 16).to_vec();
        assert_eq!(hl.test_reparse_count(), 1, "首窗整段重解析 1 次");
        assert_eq!(hl.base(), 4);
        let parse_after_init = hl.test_syntect_parse_count();

        // 上滚到 lo=2 < base=4（顶部过扫缺口），可见 [6,14] 仍全覆盖。
        let accept = hl.accept_deferred_with_visible(&b, 2, 14, 16, 6);
        assert_eq!(
            accept,
            VisibleAccept::Partial(4),
            "可见行覆盖 + 顶部过扫缺口应走 Partial 而非 pending 重锚"
        );
        assert_eq!(hl.pending(), None, "Partial 不得登记 pending（防 settle 整窗重锚）");
        assert_eq!(
            hl.test_reparse_count(),
            1,
            "Partial 判定不得触发 full_reparse（旧实现这里 false + 后续 settle +1 红）"
        );
        // 部分渲染取已覆盖子区间：命中零解析。
        let part = hl.highlight_window_with_revs(&b, 4, 14, 16).0.to_vec();
        assert_eq!(part.len(), 11);
        assert_eq!(hl.test_reparse_count(), 1, "部分渲染子区间仍命中缓存");
        assert_eq!(
            hl.test_syntect_parse_count(),
            parse_after_init,
            "部分渲染子区间零 syntect parse"
        );

        // 下一帧有界补齐顶部过扫（new_base=0 → tail=4；前缀 [0,4]+边界=5 行落前缀预算）。
        let parse_before_fill = hl.test_syntect_parse_count();
        assert!(
            hl.fill_top_overscan_bounded(&b, 2, 14, 16),
            "预算内应补齐顶部过扫缺口"
        );
        assert_eq!(hl.base(), 0, "补齐后 base 前移到 lo − lookback（饱和为 0）");
        assert_eq!(
            hl.test_reparse_count(),
            1,
            "补齐顶部过扫不得整窗重锚（旧实现 settle full_reparse +1）"
        );
        let filled_parses = hl.test_syntect_parse_count() - parse_before_fill;
        assert!(
            filled_parses > 0 && filled_parses <= TOP_FILL_PREFIX_BUDGET_ROWS,
            "补齐只解析缺口+回看（≤前缀预算），实际 {filled_parses} 行"
        );
        let got = hl.highlight_window(&b, 2, 14, 16).to_vec();
        assert_eq!(got.len(), 13);
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want = truth.highlight_window(&b, 2, 14, 16).to_vec();
        assert_eq!(got, want, "补齐收敛后应与 fresh full_reparse oracle 逐行逐样式一致");
        assert!(got.iter().all(|runs| !runs.is_empty()), "窗口所有行均应有颜色");
    }

    /// S1 正确性：多行块注释起点落在新回看/过扫缺口内（跨旧 base）时，前插补不能掩盖
    /// 旧缓存锚点缺失上下文 → 收敛判定发现 base 行样式/状态不一致后必须重锚纠正，
    /// 输出与 fresh full_reparse oracle 一致，不留下永久错色/旧色。
    #[test]
    fn upscroll_top_fill_detects_context_mismatch_and_matches_fresh_oracle() {
        // 块注释起点放新回看区行 2（旧锚点 base=4 看不到）；总范围 [0,14]=15 行落预算内。
        let mut lines: Vec<String> = (0..40)
            .map(|i| format!("let v{i}: u32 = {i};"))
            .collect();
        lines[2] = "/* block start".to_string();
        for i in 3..=10 {
            lines[i] = format!("let inside_{i}: u32 = {i};");
        }
        lines[11] = "*/".to_string();
        let text = lines.join("\n");
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 旧窗口 [20,30]（锚点 base=4，看不到行 2 的块注释开头）：行 4 被错当作代码。
        let _ = hl.highlight_window(&b, 20, 30, 16).to_vec();
        assert_eq!(hl.test_reparse_count(), 1);
        assert_eq!(hl.base(), 4);
        let old_row4 = hl.highlight_window(&b, 4, 4, 16).to_vec();

        // 上滚到 lo=2：new_base=0 能看到行 2 的块注释起点；可见行 [6,14] 仍被旧缓存
        // 覆盖 → Partial。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 14, 16, 6),
            VisibleAccept::Partial(4)
        );
        assert!(
            hl.fill_top_overscan_bounded(&b, 2, 14, 16),
            "上下文不一致应走有界重锚并补齐（总范围 15 行 ≤160）"
        );
        let got = hl.highlight_window(&b, 2, 14, 16).to_vec();
        let new_row4 = vec![got[4 - 2].clone()];
        assert_ne!(
            new_row4, old_row4,
            "块注释上下文跨 base 时旧缓存行颜色已过时，必须被纠正（旧色残留即红）"
        );
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want = truth.highlight_window(&b, 2, 14, 16).to_vec();
        assert_eq!(got, want, "重锚后应与 fresh full_reparse oracle 逐行逐样式一致");
    }

    /// 回归判别：普通 3 屏窗口前缀（207 行：回看 16 + 缺口 190 + 边界 1）上下文一致时，
    /// top-fill 只按实际前缀范围 `[new_base, base]` 走 `TOP_FILL_PREFIX_BUDGET_*`（256 行/
    /// 64KiB），必须前插 `Filled`；若误用 `EXTEND_SYNC_BUDGET_ROWS`(160 行) 作前缀门限会
    /// 拒绝（192 行级缺口任务常触发 `BudgetDenied` 死锁 → 上滚过扫补齐失效）。
    #[test]
    fn upscroll_top_fill_large_window_small_gap_converges_without_total_budget() {
        let text: String = (0..600)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 建缓存 [300,420] → base=284，覆盖 284..=420。
        let _ = hl.highlight_window(&b, 300, 420, 16).to_vec();
        assert_eq!(hl.base(), 284);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 94, 420, 16, 284),
            VisibleAccept::Partial(284),
            "上滚大缺口（lo=94<base=284）且可见行 [284,420] 已覆盖 → Partial"
        );
        let outcome = hl.fill_top_overscan_bounded_outcome(&b, 94, 420, 16);
        assert_eq!(
            outcome,
            TopFillOutcome::Filled,
            "大前缀小预算上下文一致应前插 Filled（误用 160 行门会误拒 BudgetDenied）"
        );
        assert_eq!(hl.base(), 78, "前插后 base 前移到 lo−16=78");
        assert_eq!(hl.test_reparse_count(), rep0, "一致前缀前插不得 full_reparse");
        let prefix_rows = 284 - 78 + 1;
        assert_eq!(
            hl.test_syntect_parse_count() - parse0,
            prefix_rows,
            "只解析前缀+边界行（207 行，含回看16+缺口190+边界），不得解析总窗 343 行"
        );
        assert!(
            prefix_rows > EXTEND_SYNC_BUDGET_ROWS
                && prefix_rows <= TOP_FILL_PREFIX_BUDGET_ROWS,
            "夹具前提：前缀实际解析范围应超过 160 行总预算但在前缀预算 256 内"
        );
        let got = hl.highlight_window(&b, 94, 420, 16).to_vec();
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want = truth.highlight_window(&b, 94, 420, 16).to_vec();
        assert_eq!(got, want, "前插后大窗口应与 fresh oracle 逐行逐样式一致");
        assert!(got.iter().all(|runs| !runs.is_empty()));
    }

    /// S1 有界性：顶部缺口解析字节超单帧预算时不补写、不改缓存（保持 Partial None
    /// 占位语义，交由后续自然滚动/重锚处理，不无限 RAF/不阻塞 UI）。
    #[test]
    fn upscroll_top_fill_respects_parse_byte_budget() {
        // 10 行 Long（12000B/行）合计远超 64KiB 前缀字节预算。
        let mut lines: Vec<String> = (0..30)
            .map(|i| format!("let v{i}: u32 = {i};"))
            .collect();
        for i in 10..22 {
            lines[i] = "z".repeat(12_000);
        }
        let text = lines.join("\n");
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 建缓存避开 Long 窗口：手工用 lookback 0 建在 [20,28]（覆盖可见行）。
        let _ = hl.highlight_window(&b, 20, 28, 0).to_vec();
        assert_eq!(hl.base(), 20);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        let accept = hl.accept_deferred_with_visible(&b, 10, 28, 16, 20);
        assert_eq!(accept, VisibleAccept::Partial(20));
        // new_base=0 → tail=20 含 10..20 的 Long 行：字节超预算 → 拒绝补齐。
        assert!(
            !hl.fill_top_overscan_bounded(&b, 10, 28, 16),
            "超解析字节预算应拒绝补齐"
        );
        assert_eq!(hl.base(), 20, "拒绝补齐不得改 base");
        assert_eq!(hl.test_reparse_count(), rep0, "拒绝补齐不得重锚");
        assert_eq!(
            hl.test_syntect_parse_count(),
            parse0,
            "预算预检超限时不应先解析再放弃"
        );
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 28, 16),
            TopFillOutcome::BudgetDenied,
            "显式结果应为 BudgetDenied（视图层据此记录 no-retry）"
        );
    }

    /// 评审红测（默认快测）：短行夹具，总范围 `[new_base, hi]` 行数 >160 触发失配路径
    /// `BudgetDenied`。前缀 `[new_base, base]`（5 行）在前缀预算内可临时解析并比较边界，
    /// 但失配后的整窗重锚超总预算 → 不得 `full_reparse`；前缀只作临时判定丢弃，主缓存/
    /// base/epoch/revs/pending 均不变，单帧解析量受前缀小预算约束。
    #[test]
    fn upscroll_top_fill_total_rows_budget_denied_bounded_prefix_no_reparse() {
        let mut lines: Vec<String> = (0..200)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
            .collect();
        // 注释起点位于新回看区 `[new_base, base)` 内（旧缓存锚点 base=4 看不到）。
        lines[2] = "/* comment start".to_string();
        let text = lines.join("\n");
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 旧窗口 [20,165] → base=4，覆盖 4..=165（旧锚点在注释体内，行 4 被当代码）。
        let hi = 165usize;
        let _ = hl.highlight_window(&b, 20, hi, 16).to_vec();
        assert_eq!(hl.base(), 4);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        let len0 = hl.test_cache_len();
        let epoch0 = hl.style_epoch();
        let snap0 = hl.test_snapshot_hit_count();
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, hi, 16, 6),
            VisibleAccept::Partial(4),
            "可见行覆盖应 Partial"
        );
        // 红点前提：整窗字节在预算内，但总行数 `[new_base, hi]` = 0..=165 共 166 行
        // > 160（恢复后的总预算）。
        let new_base = 2usize.saturating_sub(16);
        let total_rows = hi - new_base + 1;
        let total_bytes = parse_bytes_in_window(
            &b,
            new_base,
            hi,
            EXTEND_SYNC_BUDGET_BYTES,
            EXTEND_SYNC_BUDGET_ROWS,
        );
        assert!(
            total_bytes <= EXTEND_SYNC_BUDGET_BYTES,
            "夹具前提：整窗字节仍应在预算内（{total_bytes}），由总行数触发拒绝"
        );
        assert!(
            total_rows > EXTEND_SYNC_BUDGET_ROWS,
            "夹具前提：总行数应超预算（{total_rows}）"
        );
        let prefix_rows = 4 - new_base + 1;
        assert!(
            prefix_rows <= TOP_FILL_PREFIX_BUDGET_ROWS,
            "夹具前提：前缀+边界行应落小预算（{prefix_rows}）"
        );
        let rev10_before = hl.cached_row_for_reuse(&b, 10, false).unwrap().1;
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 2, hi, 16),
            TopFillOutcome::BudgetDenied,
            "总行数超限应返回 BudgetDenied（不得 full_reparse 整窗 166 行）"
        );
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert_eq!(
            parsed, prefix_rows,
            "超总预算只允许临时解析前缀边界行（受小预算），实际 {parsed} 行"
        );
        assert!(parsed <= TOP_FILL_PREFIX_BUDGET_ROWS);
        assert_eq!(hl.test_reparse_count(), rep0, "超预算路径不得 full_reparse");
        assert_eq!(hl.base(), 4, "超预算路径不得改 base");
        assert_eq!(hl.test_cache_len(), len0, "超预算路径不得改缓存行数");
        assert_eq!(hl.style_epoch(), epoch0, "超预算路径不得推进 style_epoch");
        assert_eq!(hl.test_snapshot_hit_count(), snap0, "超预算路径不得沉降快照/恢复");
        assert_eq!(hl.pending(), None, "超预算路径不得改 pending");
        assert_eq!(
            hl.cached_row_for_reuse(&b, 10, false).unwrap().1,
            rev10_before,
            "超预算路径不得改 line_revs"
        );
        // 直接重调仍 BudgetDenied、仍只临时解析有界前缀且主状态不变（视图层 no-retry
        // 负责同窗不再调用）。
        assert!(!hl.fill_top_overscan_bounded(&b, 2, hi, 16));
        assert!(hl.test_syntect_parse_count() - parse0 <= prefix_rows * 2);
        assert_eq!(hl.test_reparse_count(), rep0);
        assert_eq!(hl.base(), 4);
    }

    /// 慢测（`#[ignore]`）：密集近 3KiB 行，前缀 `[new_base, base]` 字节落小预算且
    /// 总行数 ≤160，但失配后整窗 `[new_base, hi]` 字节 >128KiB（总预算）——验证字节维度
    /// 的总预算门控同样只临时解析前缀、不 full_reparse、零主状态修改。手动运行：
    /// `cargo test -p editor_core upscroll_top_fill_mismatch_total_budget_byte_denied_slow -- --ignored --test-threads=1`
    #[test]
    #[ignore = "慢测：密集长行 debug syntect 解析约 30-60 秒；手动命令见函数注释"]
    fn upscroll_top_fill_mismatch_total_budget_byte_denied_slow() {
        let pad = "a".repeat(2900);
        let dense = |i: usize| format!("let v{i}: u32 = {i}; // {pad}");
        let mut lines: Vec<String> = (0..60).map(dense).collect();
        // 注释起点位于新回看区 `[new_base, base)` 内（旧缓存锚点 base=4 看不到）。
        lines[2] = format!("/* {pad}");
        let text = lines.join("\n");
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 旧窗口 [20,28] → base=4，覆盖 4..=28（旧锚点在注释体内，行 4 被当代码）。
        let _ = hl.highlight_window(&b, 20, 28, 16).to_vec();
        assert_eq!(hl.base(), 4);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        let len0 = hl.test_cache_len();
        let epoch0 = hl.style_epoch();
        let snap0 = hl.test_snapshot_hit_count();
        let hi = 49usize;
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, hi, 16, 6),
            VisibleAccept::Partial(4),
            "可见行覆盖且底部缺口 21 行 ≤160、字节 ≤128KiB 应 Partial"
        );
        // 红点前提：总行数 [0,49]=50 ≤160（行数门通过），前缀 [0,4] 字节约 14.6KiB
        // ≤64KiB（前缀字节门通过），但失配整窗总字节约 146KiB >128KiB。
        let prefix_rows = 4 - 0 + 1;
        let total_rows = hi + 1;
        let prefix_bytes = parse_bytes_in_window(
            &b,
            0,
            4,
            TOP_FILL_PREFIX_BUDGET_BYTES,
            TOP_FILL_PREFIX_BUDGET_ROWS,
        );
        let total_bytes = parse_bytes_in_window(
            &b,
            0,
            hi,
            EXTEND_SYNC_BUDGET_BYTES,
            EXTEND_SYNC_BUDGET_ROWS,
        );
        assert!(total_rows <= EXTEND_SYNC_BUDGET_ROWS, "夹具前提：总行数应 ≤160");
        assert!(
            prefix_rows <= TOP_FILL_PREFIX_BUDGET_ROWS
                && prefix_bytes <= TOP_FILL_PREFIX_BUDGET_BYTES,
            "夹具前提：前缀+边界行应落小预算（{prefix_rows} 行/{prefix_bytes}B）"
        );
        assert!(
            total_bytes > EXTEND_SYNC_BUDGET_BYTES,
            "夹具前提：失配整窗总字节应超预算（{total_bytes}）"
        );
        assert!(
            hl.fill_top_overscan_bounded_outcome(&b, 2, hi, 16) == TopFillOutcome::BudgetDenied,
            "总字节超限应返回 BudgetDenied（不得 full_reparse 越预算整窗）"
        );
        assert_eq!(
            hl.test_syntect_parse_count() - parse0,
            prefix_rows,
            "超总预算只允许临时解析前缀边界行"
        );
        assert_eq!(hl.test_reparse_count(), rep0, "超预算路径不得 full_reparse");
        assert_eq!(hl.base(), 4, "超预算路径不得改 base");
        assert_eq!(hl.test_cache_len(), len0, "超预算路径不得改缓存行数");
        assert_eq!(hl.style_epoch(), epoch0, "超预算路径不得推进 style_epoch");
        assert_eq!(hl.test_snapshot_hit_count(), snap0, "超预算路径不得沉降快照/恢复");
        assert_eq!(hl.pending(), None, "超预算路径不得改 pending");
        // 直接重调仍 BudgetDenied、仍只临时解析有界前缀且主状态不变。
        assert!(!hl.fill_top_overscan_bounded(&b, 2, hi, 16));
        assert!(hl.test_syntect_parse_count() - parse0 <= prefix_rows * 2);
        assert_eq!(hl.test_reparse_count(), rep0);
        assert_eq!(hl.base(), 4);
    }

    /// 评审 NIT：Sticky 只读复用必须拒绝 `dirty` 登记与 dark 不一致（防旧色/错色板）。
    #[test]
    fn cached_row_for_reuse_rejects_dirty_and_dark_mismatch() {
        let text: String = (0..6_000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&b, 0, 20, 16).to_vec();
        let hit = hl
            .cached_row_for_reuse(&b, 5, false)
            .expect("同文档/版本/明暗且行在缓存内应命中");
        assert_eq!(hit.0, CachedRowOrigin::Main);
        assert!(hit.1 > 0, "命中行修订应有效（非 0）");
        assert!(!hit.2.is_empty(), "命中行应有样式段");
        assert!(
            hl.cached_row_for_reuse(&b, 5, true).is_none(),
            "dark 不一致必须拒绝复用"
        );
        assert!(
            hl.cached_row_for_reuse(&b, 500, false).is_none(),
            "缓存外行必须拒绝复用"
        );
        hl.set_dirty(Some((5, 6, 0)));
        assert!(
            hl.cached_row_for_reuse(&b, 5, false).is_none(),
            "dirty 登记在途必须拒绝复用"
        );
    }

    /// 恢复预算判别：顶部预解析 [0,31] 后一次下滚 80 行缺口（≤160 行且 ≤128KiB）应走
    /// `Quick` 单帧同步 extend（恢复 db6c9a9 滚动即时高亮预算；收紧到 16 行时会 Deferred
    /// 慢半拍）——不得整窗重锚，输出与 fresh oracle 逐行逐样式一致。
    #[test]
    fn downward_scroll_quick_within_restored_budget_and_matches_oracle() {
        let rows = 6000usize;
        let doc: String = (0..rows)
            .map(|i| format!("let v{i}: u32 = {i}; // comment c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&b, 0, 31, 0).to_vec();
        let rep0 = hl.test_reparse_count();
        assert_eq!(rep0, 1, "顶部预解析应只整窗重解析 1 次");
        assert_eq!(hl.base(), 0);
        assert_eq!(
            hl.test_cache_len(),
            32,
            "大档（>5000 行）首窗无预热，缓存恰为请求窗口 32 行"
        );
        let parse0 = hl.test_syntect_parse_count();

        // 80 行缺口：≤160 行且解析字节 ≤128KiB → Quick（同步 extend）。
        let (lo, hi) = (32usize, 111usize);
        assert_eq!(
            hl.accept_deferred_with_visible(&b, lo, hi, 16, lo),
            VisibleAccept::Quick,
            "恢复后 80 行缺口应 Quick（16 行预算会 Deferred → 红）"
        );
        assert!(hl.pending().is_none(), "Quick 不得登记 pending");
        let got = hl.highlight_window(&b, lo, hi, 16).to_vec();
        assert_eq!(got.len(), hi - lo + 1);
        assert_eq!(
            hl.test_reparse_count(),
            rep0,
            "80 行小扩展应走 extend_down，不得整窗重锚"
        );
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert!(
            parsed > 0 && parsed <= EXTEND_SYNC_BUDGET_ROWS,
            "同步 extend 80 行应落恢复后的滚动预算（实际 {parsed} 行）"
        );
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want = truth.highlight_window(&b, lo, hi, 16).to_vec();
        assert_eq!(got, want, "Quick 80 行扩展应与 fresh oracle 逐行逐样式一致");
    }

    /// 恢复预算判别：200 行缺口（>160 行滚动预算）必须 `Deferred` + pending，由 fill
    /// 按 view 分片补色预算（32 行/帧、64KiB 解析字节上界含回看字节）逐帧补色，
    /// 不得整窗重锚，收敛后与 fresh oracle 逐行逐样式一致。
    #[test]
    fn downward_scroll_page_gap_beyond_budget_defers_and_frames_within_budget() {
        // 与 view 层 `HL_FILL_BUDGET_ROWS` / `HL_FILL_BUDGET_BYTES` 同源
        // （editor_core 无法跨 crate 引用 view 常量，测试内显式定义并锁口径）。
        const FILL_ROWS: usize = 32;
        const FILL_BYTES: usize = 64 * 1024;
        let rows = 6000usize;
        let doc: String = (0..rows)
            .map(|i| format!("let v{i}: u32 = {i}; // comment c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&b, 0, 31, 0).to_vec();
        let rep0 = hl.test_reparse_count();
        assert_eq!(rep0, 1, "顶部预解析应只整窗重解析 1 次");
        let mut parse_prev = hl.test_syntect_parse_count();

        // 一帧下滚 200 行：>160 行滚动预算 → Deferred + pending。
        let (lo, hi) = (32usize, 231usize);
        let accept = hl.accept_deferred_with_visible(&b, lo, hi, 16, lo);
        assert_eq!(
            accept,
            VisibleAccept::Deferred,
            "200 行缺口超 160 行滚动预算必须 Deferred"
        );
        assert!(
            hl.pending().is_some(),
            "超预算下滚应登记 pending 待 settle"
        );

        // 模拟 view 的 fill 帧：从可见顶 lo 起每帧推进 `FILL_ROWS`(32) 行前缀（lookback
        // 已由顶部缓存覆盖）；每帧新增 parse 行数 ≤32、新增解析字节 + 回看字节 ≤64KiB。
        let lookback_bytes: usize = ((lo - 16)..lo).map(|r| b.line_len(r)).sum();
        let mut cursor = lo;
        let mut last_hi = lo - 1;
        let mut frames = 0usize;
        let mut max_parse_rows = 0usize;
        let mut max_parse_bytes = 0usize;
        while cursor <= hi {
            let fetch_hi = (cursor + FILL_ROWS - 1).min(hi);
            let got = hl.highlight_window(&b, lo, fetch_hi, 16).to_vec();
            assert_eq!(got.len(), fetch_hi - lo + 1);
            let parse_now = hl.test_syntect_parse_count();
            let delta_rows = parse_now - parse_prev;
            parse_prev = parse_now;
            let delta_bytes: usize = ((last_hi + 1)..=fetch_hi).map(|r| b.line_len(r)).sum();
            assert!(
                delta_rows <= FILL_ROWS,
                "fill 单帧新增 parse 行应 ≤{FILL_ROWS}（实际 {delta_rows}，frame={frames}）"
            );
            assert!(
                delta_bytes.saturating_add(lookback_bytes) <= FILL_BYTES,
                "fill 单帧解析字节（含回看字节）应 ≤64KiB（实际 {}，frame={frames}）",
                delta_bytes + lookback_bytes
            );
            assert_eq!(
                hl.test_reparse_count(),
                rep0,
                "fill 分片不得整窗重锚（frame={frames}）"
            );
            max_parse_rows = max_parse_rows.max(delta_rows);
            max_parse_bytes = max_parse_bytes.max(delta_bytes + lookback_bytes);
            last_hi = fetch_hi;
            cursor = fetch_hi + 1;
            frames += 1;
        }
        assert_eq!(
            frames,
            (hi - lo + 1).div_ceil(FILL_ROWS),
            "200 行缺口按 32 行/帧应分 7 帧补齐"
        );
        assert!(
            max_parse_rows > 0 && max_parse_rows <= FILL_ROWS,
            "单帧最大 parse 行应落 32 行预算（实际 {max_parse_rows}）"
        );
        assert!(
            max_parse_bytes > 0 && max_parse_bytes <= FILL_BYTES,
            "单帧最大解析字节（含回看）应落 64KiB 预算（实际 {max_parse_bytes}）"
        );

        let got_final = hl.highlight_window(&b, lo, hi, 16).to_vec();
        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want_final = truth.highlight_window(&b, lo, hi, 16).to_vec();
        assert_eq!(
            got_final, want_final,
            "200 行大缺口分片收敛后应与 fresh oracle 逐行逐样式一致"
        );
        assert_eq!(
            hl.test_reparse_count(),
            rep0,
            "整个大缺口下滚过程不得出现整窗重锚"
        );
    }

    /// 恢复预算字节门：缺口行数 ≤160 但解析字节 >128KiB（Long 行密集）→ 必须
    /// `Deferred` + pending；字节落 128KiB 内（13 行 Long）→ `Quick`。防少行巨型行
    /// 绕过行数门把整段解析压到 UI 线程。
    #[test]
    fn downward_scroll_byte_budget_exceeded_defers_and_within_quick() {
        let long = format!("// {}", "z".repeat(10_000));
        let mut lines: Vec<String> = (0..6001)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
            .collect();
        for i in 1..=20 {
            lines[i] = format!("{long}{i}");
        }
        let doc = lines.join("\n");
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 大档（6001 行 >5000）首窗无预热：缓存恰为 [0,0] 1 行。
        let _ = hl.highlight_window(&b, 0, 0, 0).to_vec();
        assert_eq!(hl.test_cache_len(), 1);
        // 13 行 Long 约 130KiB ≤128KiB 边界：Quick。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 1, 13, 0, 1),
            VisibleAccept::Quick,
            "13 行 Long 字节落 128KiB 内应 Quick"
        );
        assert!(hl.pending().is_none());
        // 再加 1 行 Long（14 行 ≈140KiB >128KiB）：Deferred + pending。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 1, 14, 0, 1),
            VisibleAccept::Deferred,
            "14 行 Long 字节超 128KiB 必须 Deferred"
        );
        assert!(
            hl.pending().is_some(),
            "字节超预算下滚应登记 pending 待 settle"
        );
    }

    /// `valid_coverage_end` 判别：命中返回缓存连续覆盖末行；越界/空缓存/换文档/dirty/
    /// 版本不符/force_full 一律 `None`；纯只读不改任何计数/epoch/修订。
    #[test]
    fn valid_coverage_end_hit_bounds_stale_and_readonly() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        assert_eq!(
            hl.valid_coverage_end(&b, 0),
            None,
            "空缓存必须返回 None"
        );
        // 大档（>5000 行）无预热：窗口 [20,40] 回看 16 → base=4，连续覆盖末行 40。
        let _ = hl.highlight_window(&b, 20, 40, 16).to_vec();
        assert_eq!(hl.base(), 4);
        assert_eq!(hl.test_cache_len(), 37);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();
        let epoch0 = hl.style_epoch();
        let rev10 = hl.line_style_rev(10);
        assert_eq!(hl.valid_coverage_end(&b, 4), Some(40), "base 行命中→末行 40");
        assert_eq!(hl.valid_coverage_end(&b, 40), Some(40), "缓存末行命中→末行 40");
        assert_eq!(hl.valid_coverage_end(&b, 3), None, "row < base 越界→None");
        assert_eq!(hl.valid_coverage_end(&b, 41), None, "row >= 覆盖末行+1→None");
        assert_eq!(hl.valid_coverage_end(&b, 500), None, "远越界→None");
        // 纯只读：查询不得改计数/epoch/行修订。
        assert_eq!(hl.test_reparse_count(), rep0);
        assert_eq!(hl.test_syntect_parse_count(), parse0);
        assert_eq!(hl.style_epoch(), epoch0);
        assert_eq!(hl.line_style_rev(10), rev10);

        // dirty 在途 → None（随后清 dirty 恢复命中）。
        hl.set_dirty(Some((10, 11, 0)));
        assert_eq!(hl.valid_coverage_end(&b, 10), None, "dirty 在途必须 None");
        hl.set_dirty(None);
        assert_eq!(hl.valid_coverage_end(&b, 10), Some(40), "清 dirty 后恢复命中");

        // 换文档（id 不符）→ None。
        let other = Buffer::new(&doc);
        assert_eq!(
            hl.valid_coverage_end(&other, 10),
            None,
            "换文档（id 不符）必须 None"
        );

        // 编辑推进版本（未重解析缓存）→ None。
        let mut b_edit = Buffer::new(&doc);
        let mut hl_edit = Highlighter::new();
        hl_edit.set_language(Some("rust"));
        let _ = hl_edit.highlight_window(&b_edit, 20, 40, 16).to_vec();
        assert_eq!(hl_edit.valid_coverage_end(&b_edit, 10), Some(40));
        b_edit.apply_edit(b_edit.line_start(10)..b_edit.line_start(11), "let x = 1; // c10\n");
        hl_edit.set_dirty(None);
        assert_eq!(
            hl_edit.valid_coverage_end(&b_edit, 10),
            None,
            "版本不符必须 None"
        );

        // force_full（切色板）→ None。
        hl.set_dark(true);
        assert_eq!(
            hl.valid_coverage_end(&b, 10),
            None,
            "force_full（切色板）必须 None"
        );
    }

    /// `accept_deferred_with_visible` Partial stale 守卫：非陈旧时顶部过扫 Partial；
    /// dirty/版本不符/换文档/force_full 等陈旧状态下不得 Partial（防旧色渲染），走既有
    /// Deferred/pending 逻辑。
    #[test]
    fn accept_deferred_with_visible_partial_rejects_stale_cache() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        let _ = hl.highlight_window(&b, 20, 40, 16).to_vec();
        assert_eq!(hl.base(), 4);
        assert_eq!(hl.test_cache_len(), 37);
        // 非陈旧：顶部过扫 lo=2<base=4，可见 [6,30] 被覆盖 → Partial(4)。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 30, 16, 6),
            VisibleAccept::Partial(4),
            "非陈旧覆盖应 Partial"
        );
        assert!(hl.pending().is_none());

        // dirty 在途 → 不得 Partial，走 Deferred/pending。
        hl.set_dirty(Some((10, 11, 0)));
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 30, 16, 6),
            VisibleAccept::Deferred,
            "dirty 在途必须拒绝 Partial（防旧色）"
        );
        assert!(hl.pending().is_some(), "陈旧时应登记 pending");
        hl.set_dirty(None);
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 30, 16, 6),
            VisibleAccept::Partial(4),
            "清 dirty 后恢复 Partial"
        );

        // 换文档（id 不符）→ 不得 Partial。
        let other = Buffer::new(&doc);
        assert_eq!(
            hl.accept_deferred_with_visible(&other, 2, 30, 16, 6),
            VisibleAccept::Deferred,
            "换文档必须拒绝 Partial"
        );
        assert!(hl.pending().is_some());

        // 编辑推进版本（dirty 为空）→ 不得 Partial。
        let mut edited = Buffer::new(&doc);
        // 另建同文档高亮器验证版本跳变 guard（避免影响上面的缓存状态）。
        let mut hl2 = Highlighter::new();
        hl2.set_language(Some("rust"));
        let _ = hl2.highlight_window(&edited, 20, 40, 16).to_vec();
        assert_eq!(
            hl2.accept_deferred_with_visible(&edited, 2, 30, 16, 6),
            VisibleAccept::Partial(4)
        );
        edited.apply_edit(edited.line_start(10)..edited.line_start(11), "let x = 1;\n");
        hl2.set_dirty(None);
        assert_eq!(
            hl2.accept_deferred_with_visible(&edited, 2, 30, 16, 6),
            VisibleAccept::Deferred,
            "版本不符（非 tail_append）必须拒绝 Partial"
        );
        assert!(hl2.pending().is_some());

        // force_full（切色板）→ 不得 Partial。
        let mut hl3 = Highlighter::new();
        hl3.set_language(Some("rust"));
        let _ = hl3.highlight_window(&b, 20, 40, 16).to_vec();
        hl3.set_dark(true);
        assert_eq!(
            hl3.accept_deferred_with_visible(&b, 2, 30, 16, 6),
            VisibleAccept::Deferred,
            "force_full 必须拒绝 Partial"
        );
        assert!(hl3.pending().is_some());
    }

    /// `accept_deferred_with_visible` 底部小缺口 Partial：可见行已覆盖、仅窗口底部过扫
    /// `hi` 超出缓存尾 ≤160 行且字节 ≤128KiB → Partial(base)（view 的 Partial 分支会用
    /// `highlight_window_with_revs(cov_lo, hi)` 同步 extend 该小缺口）；缺口超行/字节预算
    /// 或可见行未覆盖 → 保持 Deferred/pending。
    #[test]
    fn accept_deferred_with_visible_partial_small_bottom_gap() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 缓存 [base=4, 40]（覆盖末行 40）。
        let _ = hl.highlight_window(&b, 20, 40, 16).to_vec();
        assert_eq!(hl.base(), 4);
        let cached_end = hl.base() + hl.test_cache_len() - 1;
        assert_eq!(cached_end, 40);

        // 正好 160 行底部缺口（hi=200，40+160）→ Partial(base=4)。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 200, 16, 6),
            VisibleAccept::Partial(4),
            "底部缺口 =160 行（预算内）应 Partial"
        );
        assert!(hl.pending().is_none(), "Partial 不得登记 pending");

        // 161 行缺口（hi=201）超行数预算 → 不 Partial，走 Deferred/pending。
        assert_eq!(
            hl.accept_deferred_with_visible(&b, 2, 201, 16, 6),
            VisibleAccept::Deferred,
            "底部缺口 161 行超预算必须 Deferred"
        );
        assert!(hl.pending().is_some());

        // 可见行起点低于 base（visible_lo < base）→ 不得 Partial。
        let mut hl2 = Highlighter::new();
        hl2.set_language(Some("rust"));
        let _ = hl2.highlight_window(&b, 20, 40, 16).to_vec();
        assert_eq!(
            hl2.accept_deferred_with_visible(&b, 2, 20, 16, 2),
            VisibleAccept::Deferred,
            "可见行 [2,20] 越过 base=4 未覆盖必须 Deferred"
        );
        assert!(hl2.pending().is_some());

        // 字节预算：底部 14 行 Long ≈140KiB >128KiB（行数 ≤160）→ 不得 Partial。
        let long = format!("// {}", "z".repeat(10_000));
        let mut lines: Vec<String> = (0..6001)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
            .collect();
        for i in 41..=60 {
            lines[i] = format!("{long}{i}");
        }
        let doc_long = lines.join("\n");
        let bl = Buffer::new(&doc_long);
        let mut hl3 = Highlighter::new();
        hl3.set_language(Some("rust"));
        let _ = hl3.highlight_window(&bl, 20, 40, 16).to_vec();
        assert_eq!(hl3.base(), 4);
        assert_eq!(
            hl3.accept_deferred_with_visible(&bl, 2, 54, 16, 6),
            VisibleAccept::Deferred,
            "底部 14 行 Long 字节超 128KiB 必须拒绝 Partial"
        );
        assert!(hl3.pending().is_some());
    }

    /// 防桥接判别式：旧缓存覆盖 [0,120] 后远跳请求 [240,271]（lookback=16）。
    /// 若走 `highlight_window_with_revs`（prepare_window），旧缓存尾 120 与 lo=240 缺口
    /// 151 行 ≤ `EXTEND_SYNC_BUDGET_ROWS`(160) 且字节 ≤128KiB → `extend_down` 会解析
    /// 121..=271 共 151 行（含 121..=239 永不出屏的桥接行）；`reanchor_window_with_revs`
    /// 强制走有界重锚，锚点 = 240−16 = 224，只解析 224..=271 共 48 行（回看 16 + 窗 32）。
    #[test]
    fn reanchor_window_with_revs_skips_bridge_extend_and_matches_oracle() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 大档（> `HL_OPEN_FIRST_SYNC_WARM_MAX_DOC`）首窗无预热：缓存恰为 [0,120]。
        let _ = hl.highlight_window(&b, 0, 120, 0).to_vec();
        assert_eq!(hl.base(), 0);
        assert_eq!(hl.test_cache_len(), 121);
        let rep0 = hl.test_reparse_count();
        let parse0 = hl.test_syntect_parse_count();

        let (runs, revs) = hl.reanchor_window_with_revs(&b, 240, 271, 16);
        assert_eq!(runs.len(), 32, "返回切片应与 [240,271] 对齐（32 行）");
        assert_eq!(revs.len(), 32, "修订切片与窗口对齐");
        assert!(revs.iter().all(|&r| r != 0), "重锚新解析行应有有效修订");
        let got = runs.to_vec();
        let parsed = hl.test_syntect_parse_count() - parse0;
        assert!(
            parsed <= 16 + 32,
            "有界重锚只解析 lookback16 + 窗 32 = 48 行（旧桥接 extend 会解析 151 行，实际 {parsed}）"
        );
        assert_eq!(parsed, 48, "无快照命中应恰解析 224..=271 共 48 行");
        assert_eq!(
            hl.test_reparse_count(),
            rep0 + 1,
            "强制重锚走 full_reparse 一次（快照不覆盖远跳区）"
        );
        assert_eq!(hl.base(), 240 - 16, "重锚锚点应为 lo−lookback=224");

        let mut truth = Highlighter::new();
        truth.set_language(Some("rust"));
        let want = truth.highlight_window(&b, 240, 271, 16).to_vec();
        assert_eq!(got, want, "有界重锚输出应与 fresh oracle 逐行逐样式一致");
    }

    /// `fill_top_overscan_bounded_outcome` API 契约：版本/状态失效校验先于 `covered`——
    /// 陈旧缓存即使覆盖请求窗也必须返回 `NotApplicable` 而非 `Covered`；恢复有效后
    /// （清 dirty / 重解析清 force_full）才返回 `Covered`。
    #[test]
    fn fill_top_overscan_covered_stale_returns_not_applicable() {
        let doc: String = (0..6000)
            .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
            .collect();
        let b = Buffer::new(&doc);
        let mut hl = Highlighter::new();
        hl.set_language(Some("rust"));
        // 缓存 [base=4, 40]，请求窗 [10,30] 落在覆盖内。
        let _ = hl.highlight_window(&b, 20, 40, 16).to_vec();
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 30, 16),
            TopFillOutcome::Covered,
            "缓存有效且覆盖请求窗应 Covered"
        );

        // dirty 在途：覆盖仍成立但缓存陈旧 → 必须 NotApplicable（旧顺序返回 Covered）。
        hl.set_dirty(Some((10, 11, 0)));
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 30, 16),
            TopFillOutcome::NotApplicable,
            "dirty 陈旧缓存不得返回 Covered"
        );
        hl.set_dirty(None);
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 30, 16),
            TopFillOutcome::Covered,
            "清 dirty 恢复有效后应 Covered"
        );

        // force_full（切色板）：覆盖仍成立但强制重解析未做 → NotApplicable。
        hl.set_dark(true);
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 30, 16),
            TopFillOutcome::NotApplicable,
            "force_full 陈旧缓存不得返回 Covered"
        );
        // 重解析恢复有效（清 force_full）后重新命中 Covered。
        let _ = hl.highlight_window(&b, 10, 30, 16).to_vec();
        assert_eq!(
            hl.fill_top_overscan_bounded_outcome(&b, 10, 30, 16),
            TopFillOutcome::Covered,
            "force_full 重解析恢复有效后应 Covered"
        );
    }
}
