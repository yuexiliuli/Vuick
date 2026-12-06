//! 文本缓冲：**单绳存储 + 可逆编辑记录**。
//!
//! 设计吸收：
//! - **VSCode/Monaco**：不建逐行对象（`ropey::Rope` 一棵树承载全文，行号查询 O(log n)），
//!   内存与文档大小成正比；编辑只记录「操作」而非整篇快照。
//! - **zed**：编辑事务是撤销/重做的最小单位，光标随事务一起恢复（见 [`crate::editor::undo`]）。
//!
//! 坐标约定：对外一律 **UTF-8 字节偏移**（Rope 切片天然按字节）；行/列换算由
//! [`RopeExt`]（`crate::editor::rope_ext`，收编自 gpui-component）提供，列在本模块里
//! 指「字符列」（Unicode 标量数），与渲染的等宽列同向。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

/// 大文档「先瞬时显示」占位横向量程的**采样步长**：均匀每隔这么多行算一次行宽。
/// 取 256 → 116MB(3.2M 行) 只算 ~12.5k 行（<1ms），远快于全量 [`compute_line_stats`]（7.3s）。
/// 可见性：`editor`（视图层）的 `tests/logic.rs` 跨 crate 引用，按「测试支撑 doc(hidden) pub」暴露。
#[doc(hidden)]
pub const LINE_SAMPLE_STRIDE: usize = 256;
/// 采样估计放大系数：采样间距可能漏掉个别极长行，放大补偿（宁可高估多留白）。
/// 可见性：同上，供 `editor` 视图层 `tests/logic.rs` 断言采样放大语义。
#[doc(hidden)]
pub const LINE_SAMPLE_SAFETY: f32 = 1.2;

/// 行宽统计「全量精确 vs 抽样占位」的行数阈值：行数**超过**它时，[`Buffer::new`] /
/// [`Buffer::from_rope`]（即 `recompute_max_line` 全量路径）不再同步全量扫描，改用
/// [`sample_line_stats`] 抽样占位（<1ms）+ 标 [`Self::stats_pending`]，由编辑器后台
/// `compute_line_stats → apply_stats`（「已编辑」守卫）无缝校正。
///
/// 选型口径与既有 `<200k` 常态化门禁（`FOLD_CANDIDATE_FULL_MAX_LINES=200_000`，
/// 折叠/括号扫描越过它即短路）保持一致：该量级以下全量扫描费既有界且可接受
/// （release ≈0.7µs/行 → 200k 行 ≈150ms），保持「小/中档逐字节精确」零回归；之上的
/// 大文档（126MB/3.29M 行 debug 全量 35.6s / release 2.37s）正是「打开即卡死」根因，
/// 用抽样占位 + 后台补全把主线程同步扫描从 O(全部行) 降到 O(行数/256)。
pub const LINE_STATS_FULL_MAX_LINES: usize = 200_000;

use gpui::SharedString;
use ropey::LineType;
use ropey::Rope;

use super::rope_ext::{Bias, RopeExt};

/// `Buffer` 实例唯一 id 发号器（1 起，永不回退）。
///
/// 目的：`set_text`/`set_rope_with_stats`（`reset_document` 级联）整篇替换 Buffer 后
/// version 归零，会撞上上一份文档的缓存键；`id` 作「文档身份」维度 O(1) 判别，替换
/// 后必为新 id → 旧缓存必 miss → 自愈重扫，无需调用方显式清缓存、也无需每帧对
/// 窗口文本重哈希撞键防护（见 `crate::editor::markdown::MarkdownDecor::scan_window`）。
static NEXT_BUFFER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 一条已应用的文本编辑（可逆），撤销/重做的原子单位。
///
/// 语义：把 ``[`start`, `start+old_text.len()`)`` 替换为 `new_text`。
/// `range`（替换位置）在「编辑后」文本中依然有效，因为撤销/重做按严格 LIFO 回放，
/// 之前/之后的编辑不会改变本记录锚点之后的相对位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// 被替换区间的起点（同时也是撤销/重做替换的锚点）。
    pub start: usize,
    /// 被移除的旧文本（撤销时插回）。
    pub old_text: SharedString,
    /// 插入的新文本（重做时插回）。
    pub new_text: SharedString,
}

impl Edit {
    /// 编辑前被替换的区间。
    pub fn replaced_range(&self) -> Range<usize> {
        self.start..self.start + self.old_text.len()
    }

    /// 编辑后新文本占据的区间。
    pub fn inserted_range(&self) -> Range<usize> {
        self.start..self.start + self.new_text.len()
    }

    /// 全局字节增量（新文长度 − 旧文长度）。
    pub fn delta(&self) -> isize {
        self.new_text.len() as isize - self.old_text.len() as isize
    }

    /// `new_text` 是否包含换行（Enter/粘贴会因此成为独立撤销单元）。
    pub fn inserts_newline(&self) -> bool {
        self.new_text.contains(['\n', '\r'])
    }

    /// 逆操作：把 `new_text` 换回 `old_text`（撤销时应用）。
    pub fn reversed(&self) -> Edit {
        Edit {
            start: self.start,
            old_text: self.new_text.clone(),
            new_text: self.old_text.clone(),
        }
    }
}

/// 单字符的「渲染宽度单位」（等宽格数，供横向内容宽度估算）。
///
/// - Tab = 4 格；
/// - ASCII（0x00-0x7F）= 1 格；
/// - 其余（CJK 全角、emoji、复杂文字等）保守按 2 格。
///
/// 宁可高估（横向多留白）也绝不低估：低估会让 `StyledText` 在行内折行，行号、
/// 点击、光标全部错位并重叠（用户实测：中文长行自动"换行"、序号没对齐、点下一行
/// 文本重叠）。
pub fn char_width_units(c: char) -> usize {
    match c {
        '\t' => 4,
        c if c.is_ascii() => 1,
        _ => 2,
    }
}

/// 行宽直方图（multiset）：宽度单位 → 拥有该宽度的行数（见 [`char_width_units`]，
/// CJK/全角=2、ASCII=1、Tab=4）。最宽行 = `keys().next_back()`(O(1))。
/// 拆 editor crate 后被 app（file_ops/open_progress）跨 crate 消费 → 转 pub。
pub type LineWidthHistogram = BTreeMap<usize, usize>;

/// 按逻辑行号取只读 Rope 的行文本（无 `Buffer` 外壳；越界返回空）。
/// 供后台线程的折叠候选 / 括号配对扫描使用（Rope 为 O(1) COW 快照）。
/// 可见性：`editor`（视图层）的 `document.rs`/`editing.rs` 跨 crate 消费 → 转 pub。
pub fn line_shared(rope: &Rope, line: usize) -> SharedString {
    if line >= rope.lines_len() {
        return SharedString::new_static("");
    }
    SharedString::from(rope.slice_line(line).to_string())
}

/// 按逻辑行号取只读 Rope 的行文本**借用视图**（无 `Buffer` 外壳；越界返回空）。
///
/// 零拷贝语义：行落在**单个 rope 叶 piece 内** → `Cow::Borrowed` 直接借用叶内存
/// （`RopeSlice::as_str` 对单叶返回 `&str`，O(1)，免逐行堆分配+拷贝）；仅**跨 chunk**
/// 拼接线（罕见，行跨多个叶）才 `Cow::Owned` 拼接兜底。find 大档全档扫描用它消除
/// 「每行一次 `to_string()`」的主成本（126MB/3.29M 行 debug 全扫 ≈65s 的主因）。
/// 借用安全：后台线程持 Rope O(1) COW 快照（Arc 共享），闭包内逐行借用、逐行消费，
/// 不跨 `line(row)` 调用滞留借用。
pub fn line_view(rope: &Rope, line: usize) -> Cow<'_, str> {
    if line >= rope.lines_len() {
        return Cow::Borrowed("");
    }
    let slice = rope.slice_line(line);
    match slice.as_str() {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(slice.to_string()),
    }
}

/// 纯计函数（不依赖 `&mut Buffer`，可放后台线程）：统计全文的行宽直方图与
/// 最长行字符数。与 [`Buffer::recompute_max_line`] 等价，但可以在后台算好后
/// 经 [`Buffer::from_parts`] O(1) 装配，避免打开大文档时在 UI 线程全量重扫。
/// 拆 editor crate 后被 app（file_ops/open_progress）跨 crate 消费 → 转 pub。
pub fn compute_line_stats(rope: &Rope) -> (usize, LineWidthHistogram) {
    let mut hist = LineWidthHistogram::new();
    let mut mx_chars = 0usize;
    // 共享骨架流式行迭代（P2）：一次 chunk 扫描取代「每行 `slice_line(i)` B-tree
    // 下降」——单块行零拷贝、跨块行 Owned 拼接；行/宽度/字符数与 slice_line 逐位一致
    // （`compute_line_stats_matches_slice_line_reference` 判别式护）。
    for (_, _, line) in crate::rope_ext::ChunkCursor::new(rope, 0, 0) {
        let s = line.as_str();
        let units = s.chars().map(char_width_units).sum::<usize>();
        *hist.entry(units).or_insert(0) += 1;
        mx_chars = mx_chars.max(s.chars().count());
    }
    (mx_chars, hist)
}

/// 大文档「先瞬时显示」的**占位横向量程**：均匀采样 [`LINE_SAMPLE_STRIDE`] 行算
/// 行宽，取最大值 × [`LINE_SAMPLE_SAFETY`] 作为估计放入直方图（单条目的「伪计数」——
/// 只服务于 [`Buffer::max_line_units`] 的 O(1) 最宽行查询）。真统计由后台
/// [`compute_line_stats`] 全量算出后经 [`Buffer::apply_stats`] O(1) 替换。
///
/// 效果：打开后横向滚动条量程**立刻**接近真实（无需等 116MB ≈ 7.3s 的全量统计），
/// 长行可立即左右平移；真值到位后 `apply_stats` 无缝校正。
///
/// 注意这是**采样估计**，不是硬上界：均匀间距可能漏掉个别极长行（如某条超长行整体
/// 落在采样格之外，甚至所有采样行都空/短时 est=0 → 空直方图），此类长行要等真统计
/// 到达后才可滚到尾部——×[`LINE_SAMPLE_SAFETY`] 只缓解常见情况，不保证覆盖最坏样本。
/// 若编辑发生在真统计到达前，`apply_stats` 会被「已编辑」守卫跳过，占位估计保持
/// （作为近似值，配合行宽直方图增量维护仍稳健）。
/// 可见性：`editor`（视图层）的 `tests/logic.rs` 跨 crate 引用，按「测试支撑 doc(hidden) pub」暴露。
#[doc(hidden)]
pub fn sample_line_stats(rope: &Rope) -> (usize, LineWidthHistogram) {
    let n = rope.lines_len();
    let mut mx_units = 0usize;
    let mut mx_chars = 0usize;
    let mut i = 0usize;
    while i < n {
        let line = rope.slice_line(i);
        let units = line.chars().map(char_width_units).sum::<usize>();
        mx_units = mx_units.max(units);
        mx_chars = mx_chars.max(line.chars().count());
        i += LINE_SAMPLE_STRIDE;
    }
    let est = ((mx_units as f32 * LINE_SAMPLE_SAFETY).ceil() as usize).max(mx_units);
    let hist = if est > 0 {
        LineWidthHistogram::from([(est, 1)])
    } else {
        // 全空行（est=0）：保持空直方图语义（无内容 → 无横向量程）。
        LineWidthHistogram::new()
    };
    (mx_chars, hist)
}

/// 文本缓冲：Rope 全文 + 版本号（供缓存失效判断）。
///
/// 行模型：以 LF 为行分隔符（`metric_lines_lf`，CR 视为普通字符）；
/// 尾部换行会产生一个「幻影空行」（`"a\n"` 视为 2 行）——与编辑器
/// 的行模型一致：光标可停留在末尾空行上。
#[derive(Clone)]
pub struct Buffer {
    text: Rope,
    version: u64,
    /// 实例唯一 id（文档身份，见 [`NEXT_BUFFER_ID`]）：`Clone` 沿用同 id（同文档），
    /// `new/from_rope/from_parts` 各发新 id（新文档）。
    id: u64,
    /// 全文最长（字符数，Unicode 标量）的行 —— 保留给等宽列近似/测试。
    /// 一致性：`Buffer::new/from_rope/set_text` 全量重算；编辑类操作**只增不减**
    /// （`refresh_max` 被增大的行更新），删除最长行后保持旧值（横向过度留白可接受，
    /// 换来编辑最长行时 O(编辑大小) 而非 O(n) 每次重扫）。
    max_line_chars: usize,
    /// 行宽直方图（multiset）：宽度单位 → 拥有该宽度的行数（见 [`char_width_units`]，
    /// CJK/全角=2、ASCII=1、Tab=4）。最宽行 = `keys().next_back()`(O(1))。
    ///
    /// **始终精确且增量维护**：编辑时先删旧受影响行的整行宽、再加新受影响行的整行宽
    /// （O(受影响行 × log L)，L=不同宽度数）——删除长内容后横向滚动条量程立即精确
    /// 收敛，不欠 O(1) 旧上界、也不做同步 O(n) 全量重扫。
    line_width_histogram: LineWidthHistogram,
    /// 渐进打开「纯尾追加运行」标记：`Some((start_version, start_row))` 表示自版本
    /// `start_version` 起，本缓冲只发生过**尾部追加**（无编辑/撤销/重做/整篇替换），
    /// 且首个追加内容的起始逻辑行为 `start_row`（= 首块追加前的行数）。任何非追加变更
    /// 都会把它抹成 `None`。高亮器据此判定「版本虽推进、但当前已解析窗口的内容未变」，
    /// 从而跨块复用高亮缓存、避免渐进打开时每块对可视窗口整段重解析（大 .rs 各 ~91ms）。
    tail_append: Option<(u64, usize)>,
    /// 行宽统计是否为「抽样占位」态：`true` = 大文档（> [`LINE_STATS_FULL_MAX_LINES`]）
    /// 经 [`Self::new`]/[`Self::from_rope`] 只用 `sample_line_stats` 采样估计（<1ms），
    /// 真全量 `compute_line_stats` 尚未应用；`false` = 统计精确（全量算好或由调用方
    /// `from_parts`/`apply_stats` 提供）。占位态下 [`Self::max_line_units`]/[`Self::max_line_chars`]
    /// 是采样估计（×[`LINE_SAMPLE_SAFETY`] 放大），消费方应允许其后被后台
    /// [`Self::apply_stats`]（「已编辑」守卫）无缝校正。
    stats_pending: bool,
    /// find 大档后台整档扫描的「无 ſ/K」惰性 memo（见 [`FindSpecialFoldMemo`]）：
    /// 键 = `self.id`（Buffer 身份）+ 写入时 `version`；换文档/编辑自动失效。
    find_no_special_fold: Option<FindSpecialFoldMemo>,
}

/// find 大档后台整档扫描的「文档无 ſ/K」惰性 memo（P2：从 CodeEditor 迁入 Buffer）：
/// `version` = 写入时 Buffer 版本（读侧版本不一致即失效）。
///
/// **跨 tab 共享在当前架构不成立**：每 tab 是独立 CodeEditor + 独立 Buffer 实例
/// （[`NEXT_BUFFER_ID`] 每实例发新 `id`），两个 tab 开同一文件 → 两个不同 `id` →
/// 各自 miss 重探。本次迁移只取「memo 随内容实体（id/version）自然失效、换文档自愈、
/// 不再靠视图层手动复位」的语义顺位；未来若引入「同文档共享 Buffer 实例」重构，
/// 本 memo 将自动获得跨 tab 共享。[`crate::find::rope_no_special_fold`] 为探针值来源。
#[derive(Clone, Copy)]
pub struct FindSpecialFoldMemo {
    version: u64,
    value: bool,
}

impl Default for Buffer {
    fn default() -> Self {
        Self {
            text: Rope::from(""),
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: BTreeMap::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
        }
    }
}

impl Buffer {
    /// 以文本创建缓冲。大文档（> [`LINE_STATS_FULL_MAX_LINES`] 行）走抽样占位 +
    /// `stats_pending`，真统计由后台 `compute_line_stats → apply_stats` 校正——不再在
    /// 构造线程同步全量扫描（126MB/3.29M 行 open 卡死根因，见 [`recompute_max_line`]）。
    pub fn new(source: impl AsRef<str>) -> Self {
        let mut b = Self {
            text: Rope::from(source.as_ref()),
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: BTreeMap::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
        };
        b.recompute_max_line();
        b
    }

    /// 已经存在 Rope 时直接接管（避免一次整篇拷贝）。大文档同 [`Self::new`] 的抽样占位
    /// 口径（构造线程零全量扫描）。
    pub fn from_rope(text: Rope) -> Self {
        let mut b = Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: LineWidthHistogram::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
        };
        b.recompute_max_line();
        b
    }

    /// 直接用外部（后台线程）算好的统计装配，跳过全量重扫（打开大文档的 O(1)
    /// 装配路径；统计通常须来自 [`compute_line_stats`]——若带入的是 [`sample_line_stats`]
    /// 抽样占位（见 `shell_core::file_ops::prepare_text` 大档防线），横向量程为近似值，
    /// 且因本路径 `stats_pending=false` 不会有后台校正，仅作「避免卡死」兜底）。
    pub fn from_parts(
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: LineWidthHistogram,
    ) -> Self {
        Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars,
            line_width_histogram,
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
        }
    }

    /// 「先瞬时显示、后台补齐统计」路径用：全文已由 [`Self::from_parts`] 挂上（统计为
    /// 占位），后台算好真统计后 O(1) 替换。**要求文本自挂载以来未变**（调用方以版本/
    /// 编辑计数 guard），否则替换会覆盖增量维护的直方图、横向滑动条短暂失真。
    pub fn apply_stats(&mut self, max_line_chars: usize, line_width_histogram: LineWidthHistogram) {
        self.max_line_chars = max_line_chars;
        self.line_width_histogram = line_width_histogram;
        self.stats_pending = false;
    }

    /// 大文档打开「整篇换装」专用（`CodeEditor::set_rope_with_stats_keep_highlight` 的
    /// 底层）：把全文 Rope **整体替换**，但**保留实例 id**、版本 +1、并标记「新内容自
    /// `tail_append_row` 行起为尾部追加」——而不是像 [`Self::from_parts`] 那样发新 id。
    ///
    /// 目的：换装前（挂载首块）已解析的可见窗口在新全文里**逐位相同**（全文 = 首块 +
    /// 其后追加），交给高亮器 `tail_append` A0 门控跨版本复用窗口缓存——否则整窗零收益
    /// 重解析（大 `.rs` 首窗 syntect ~620ms debug，即用户「打开 .rs 会卡一下」根因）。
    ///
    /// 约束：仅 open 流水线 EOF 收尾、且挂载后未编辑（版本必为 0）时可调；普通
    /// `set_text`/`set_rope_with_stats` 仍走 `from_parts` 新 id 全量作废。
    /// 可见性：`editor`（视图层）的 `document.rs` 跨 crate 消费 → 转 pub。
    pub fn replace_text_keep_id(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: LineWidthHistogram,
        tail_append_row: usize,
    ) {
        self.text = text;
        self.version += 1;
        self.max_line_chars = max_line_chars;
        self.line_width_histogram = line_width_histogram;
        // 视作「纯尾追加运行」（与 `append_chunk` 同款语义，供高亮器 A0 门控）：
        // 自本版本起「新增内容」都在挂载首块行数之后；首块已解析窗口内容未变。
        self.tail_append = Some((self.version, tail_append_row));
        // 换装整篇时统计由调用方（后台算好）精确提供 → 退出占位态。
        self.stats_pending = false;
    }

    /// 大文档「分块渐进装配」用：把后台已归一化的一块文本追到全文末尾（ropey
    /// `insert` 到字节末尾，O(块大小)），并合并本块的行宽统计（O(本块行数)）。
    ///
    /// 语义约束（调用方〔`crate::app::open_progress`〕保证）：
    /// - `text` 只含**完整行**（除文件末尾的未结束行外，均以 `\n` 结尾），绝不出现
    ///   被劈开的行——否则 `chunk_hist` 的「整行」直方图与逐块合并不成立；
    /// - `chunk_hist` / `chunk_max_chars` 是本块这些完整行的精确统计。
    ///
    /// 与 [`Self::apply_edit`] 的区别：**不产生可逆编辑记录、不算用户编辑**
    /// （撤销栈/脏标记/编辑事件都不涉及），只推进 `version` 让缓存失效。
    pub fn append_chunk(
        &mut self,
        text: &str,
        chunk_max_chars: usize,
        chunk_hist: LineWidthHistogram,
    ) {
        if !text.is_empty() {
            // 追加前的行数 = 新内容的起始逻辑行。记录「纯尾追加运行」：多块连续追加时
            // 起始行取最早一块（追加永远在尾部，后块起始行只会更靠后），起始版本保留
            // 首次的——高亮器用 `start_version ≤ gated_version+1` 判定本次版本推进是否
            // 完全由尾追加造成（中间夹编辑会让起点版本前移被重置逻辑排除）。
            let start_row = self.line_count();
            self.text.insert(self.text.len(), text);
            self.version += 1;
            self.tail_append = Some(match self.tail_append {
                Some((sv, sr)) => (sv, sr.min(start_row)),
                None => (self.version, start_row),
            });
        }
        self.max_line_chars = self.max_line_chars.max(chunk_max_chars);
        for (w, c) in chunk_hist {
            *self.line_width_histogram.entry(w).or_insert(0) += c;
        }
    }

    /// 当前「纯尾追加运行」的起始 `(版本, 首个追加行)`；无在途尾追加 = `None`。
    /// 供高亮器在版本变更时判定「追加区是否完全落在当前已解析窗口之下」（见
    /// [`Self::append_chunk`] 与 `crate::editor::highlight` 的门控）。
    /// 可见性：`editor`（视图层）的 `tests/logic.rs` 跨 crate 引用，按「测试支撑 doc(hidden) pub」暴露。
    #[doc(hidden)]
    pub fn tail_append(&self) -> Option<(u64, usize)> {
        self.tail_append
    }

    /// 全文最长行（字符数）——O(1) 读，供等宽列近似/测试。
    pub fn max_line_chars(&self) -> usize {
        self.max_line_chars
    }

    /// 行宽统计是否为「抽样占位」态（[`Self::new`]/[`Self::from_rope`] 遇大文档时置位，
    /// [`Self::apply_stats`] 应用真统计后清除）。占位态下 [`Self::max_line_units`]/
    /// [`Self::max_line_chars`] 是 ×[`LINE_SAMPLE_SAFETY`] 的采样估计——消费方应允许
    /// 其后被后台 [`Self::apply_stats`]（「已编辑」守卫）无缝校正；不要求精确的路径
    /// （横向滑动条量程、找宽）可直接用占位值。
    pub fn stats_pending(&self) -> bool {
        self.stats_pending
    }

    /// 全文最宽行（宽度单位）——O(1) 读，供横向内容宽度（不折行的依据）。
    /// multiset 始终精确，编辑后立即反映真实最宽行。
    pub fn max_line_units(&self) -> usize {
        self.line_width_histogram
            .keys()
            .next_back()
            .copied()
            .unwrap_or_default()
    }

    /// 某行的宽度单位（O(行内容)）。
    fn line_units(&self, i: usize) -> usize {
        self.text.slice_line(i).chars().map(char_width_units).sum()
    }

    /// `[a, b]` 各行的宽度 collect（替换前捕获旧行宽用；注意替换后这些行可能消失）。
    fn line_widths_in(&self, a: usize, b: usize) -> Vec<usize> {
        (a..=b).map(|i| self.line_units(i)).collect()
    }

    /// 从直方图减一行宽度；计数归零则移除键。
    fn remove_line_width(&mut self, w: usize) {
        if let Some(c) = self.line_width_histogram.get_mut(&w) {
            *c -= 1;
            if *c == 0 {
                self.line_width_histogram.remove(&w);
            }
        }
    }

    /// 向直方图加一行宽度。
    fn add_line_width(&mut self, w: usize) {
        *self.line_width_histogram.entry(w).or_insert(0) += 1;
    }

    /// 编辑后的行宽直方图维护 + `max_line_chars`（只增不减）：先减被替换旧行的
    /// 整行宽（`old_widths` 须在替换前捕获），再加新行 `[old_line_a, new_line_b]`
    /// 的整行宽。行宽全用**整行**口径（边界被部分覆盖的行也要整体换新）。
    fn refresh_lines(&mut self, old_widths: Vec<usize>, old_line_a: usize, new_line_b: usize) {
        for w in old_widths {
            self.remove_line_width(w);
        }
        let mut mx_chars = self.max_line_chars;
        for i in old_line_a..=new_line_b {
            let (units, chars) = {
                let line = self.text.slice_line(i);
                (
                    line.chars().map(char_width_units).sum::<usize>(),
                    line.chars().count(),
                )
            };
            self.add_line_width(units);
            mx_chars = mx_chars.max(chars);
        }
        self.max_line_chars = mx_chars;
    }

    fn recompute_max_line(&mut self) {
        let t = std::time::Instant::now();
        if self.text.lines_len() > LINE_STATS_FULL_MAX_LINES {
            // 大文档：抽样占位（采样 `行数/256` 行，<1ms）+ 标 `stats_pending`。真全量
            // 统计由后台 `compute_line_stats` 算出后经 [`Self::apply_stats`]（「已编辑」
            // 守卫） O(1) 校正──构造线程（含 UI 主线程 `set_text`/直连加载）不再背
            // `compute_line_stats` 的 O(全部行) 同步扫描（126MB/3.29M 行 debug 35.6s /
            // release 2.37s =「打开即卡死」根因）。小/中档（≤ 阈值）保持既有全量精确。
            let (mx, hist) = sample_line_stats(&self.text);
            self.line_width_histogram = hist;
            self.max_line_chars = mx;
            self.stats_pending = true;
        } else {
            let (mx, hist) = compute_line_stats(&self.text);
            self.line_width_histogram = hist;
            self.max_line_chars = mx;
            self.stats_pending = false;
        }
        if std::env::var_os("MD_OPEN_DEBUG").is_some() {
            eprintln!(
                "[MD_OPEN_DEBUG] Buffer::recompute_max_line({} 行): {} ms",
                self.text.lines_len(),
                t.elapsed().as_millis()
            );
        }
    }

    /// 底层文本（只读）。
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// 缓存失效版本号：每次编辑 +1，高亮/布局缓存据此判定是否过期。
    pub fn version(&self) -> u64 {
        self.version
    }

    /// 实例唯一 id（文档身份）：换 Buffer 后 version 归零，`id` 用于判别「是否同一份
    /// 文档」——O(1) 读，供 md 装饰等跨 Buffer 缓存区分文档、以及后台补全统计落回时
    /// 的「同一文档」守卫（跨文档误 apply 会污染行宽直方图），见 [`NEXT_BUFFER_ID`]。
    pub fn id(&self) -> u64 {
        self.id
    }

    /// find 大档「无 ſ/K」惰性 memo（见 [`FindSpecialFoldMemo`]）：版本已推进（编辑/换档）
    /// → `None` 触发下次重探；未变 → 复用探针结果。
    pub fn find_no_special_fold(&self) -> Option<bool> {
        let m = self.find_no_special_fold?;
        (m.version == self.version).then_some(m.value)
    }

    /// 写回「无 ſ/K」惰性 memo（记录当前版本）。调用方须先持「`id`/`version` 未变」守卫
    /// （`find_goto` 后台探针回写即如此），防用旧内容探针结果以新版本号占领槽位。
    pub fn set_find_no_special_fold(&mut self, value: bool) {
        self.find_no_special_fold = Some(FindSpecialFoldMemo {
            version: self.version,
            value,
        });
    }

    /// 总字节数。
    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.len() == 0
    }

    /// 总字符数（Unicode 标量）。
    pub fn char_count(&self) -> usize {
        self.text.len_chars()
    }

    /// UTF-16 code unit 总数（IME 用）。
    pub fn len_utf16(&self) -> usize {
        self.text.len_utf16()
    }

    /// 字节偏移 → UTF-16 偏移（O(log n)）。
    pub fn byte_to_utf16(&self, offset: usize) -> usize {
        self.text.byte_to_utf16_idx(offset.min(self.text.len()))
    }

    /// UTF-16 偏移 → 字节偏移（O(log n)）。
    pub fn utf16_to_byte(&self, offset_utf16: usize) -> usize {
        self.text
            .utf16_to_byte_idx(offset_utf16.min(self.text.len_utf16()))
    }

    /// 行数（LF 分隔；尾换行产生幻影空行）——编辑器光标模型语义。
    pub fn line_count(&self) -> usize {
        self.text.lines_len()
    }

    /// 显示语义行数（与 `str::lines()` 一致：`"a\nb\n"`→2，尾换行不追加一行）。
    /// 与 [`line_count`]（含幻影空行，供 ListState/光标定位用）不同——状态栏/统计用这个。
    /// O(log n)（只查末行是否为空），不物化全文。
    pub fn display_line_count(&self) -> usize {
        let n = self.text.lines_len();
        // 非空文本的末行为空 ⟺ 以换行结尾（ropey 幻影空行 = str::lines 丢弃的尾段；"\r\n" 同理）。
        let trailing_newline = !self.is_empty() && self.text.line_len(n - 1) == 0;
        (n - usize::from(trailing_newline)).max(1)
    }

    /// 行首字节偏移。
    pub fn line_start(&self, line: usize) -> usize {
        self.text.line_start_offset(line)
    }

    /// 行尾字节偏移（不含换行符）。
    pub fn line_end(&self, line: usize) -> usize {
        self.text.line_end_offset(line)
    }

    /// 行内容字节长（不含换行符及之外的尾部）。
    pub fn line_len(&self, line: usize) -> usize {
        self.text.line_len(line)
    }

    /// 字节偏移所在行。
    pub fn line_of_offset(&self, offset: usize) -> usize {
        let offset = self.clip(offset);
        self.text.byte_to_line_idx(offset, LineType::LF)
    }

    /// 字节偏移在当前行内的字节列。
    pub fn byte_column(&self, offset: usize) -> usize {
        let offset = self.clip(offset);
        offset - self.line_start(self.line_of_offset(offset))
    }

    /// 字节偏移在当前行内的字符列（Unicode 标量，O(行)）。
    pub fn char_column(&self, offset: usize) -> usize {
        let offset = self.clip(offset);
        let line = self.line_of_offset(offset);
        self.text
            .slice_line(line)
            .slice(..self.byte_column(offset))
            .chars()
            .count()
    }

    /// 字节偏移在当前行内的「宽度单位」列（O(行)，见 [`char_width_units`])——
    /// 与渲染等宽格一致：CJK 一个占 2 格。横向滚动/光标 reveal 用这个，否则
    /// 中文长行按字符列 reveal 会少滚一半，光标跑出可视区。
    pub fn unit_column(&self, offset: usize) -> usize {
        let offset = self.clip(offset);
        let line = self.line_of_offset(offset);
        self.text
            .slice_line(line)
            .slice(..self.byte_column(offset))
            .chars()
            .map(char_width_units)
            .sum()
    }

    /// 把「行内字符列」换算回字节偏移（越界夹到行尾；O(行)）。
    pub fn offset_for_char_column(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.line_count().saturating_sub(1));
        let ls = self.line_start(line);
        let le = self.line_end(line);
        let mut bytes = 0usize;
        for (n, ch) in self.text.slice(ls..le).chars().enumerate() {
            if n >= column {
                break;
            }
            bytes += ch.len_utf8();
        }
        ls + bytes
    }

    /// 某行的文本（不含换行符；越界返回空）。
    pub fn line_text(&self, line: usize) -> SharedString {
        SharedString::from(self.text.slice_line(line).to_string())
    }

    /// 某行的文本借用视图（不含换行符；越界返回空）。单 chunk 行 → `Cow::Borrowed`
    /// 零拷贝（免堆分配）；跨 chunk 行（罕见）→ `Cow::Owned`。find 全档扫描热路径用
    /// 它替代 [`Self::line_text`]/[`crate::buffer::line_shared`] 的逐行 `to_string()`。
    pub fn line_view(&self, line: usize) -> Cow<'_, str> {
        let ls = self.line_start(line);
        let le = self.line_end(line);
        match self.text.slice(ls..le).as_str() {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Owned(self.text.slice(ls..le).to_string()),
        }
    }

    /// 截取某行的部分文本（`from_char` ~ `from_char+max_chars`，字符列），
    /// 用于横向滚动的窗口渲染（避免每次整行整形）。
    pub fn line_text_window(
        &self,
        line: usize,
        from_char: usize,
        max_chars: usize,
    ) -> SharedString {
        let ls = self.line_start(line);
        let le = self.line_end(line);
        if ls >= le {
            return SharedString::new_static("");
        }
        let mut start_byte = ls;
        let mut n = 0usize;
        for ch in self.text.slice(ls..le).chars() {
            if n >= from_char {
                break;
            }
            start_byte += ch.len_utf8();
            n += 1;
        }
        let mut end_byte = start_byte;
        n = 0;
        for ch in self.text.slice(start_byte..le).chars() {
            if n >= max_chars {
                break;
            }
            end_byte += ch.len_utf8();
            n += 1;
        }
        SharedString::from(self.text.slice(start_byte..end_byte).to_string())
    }

    /// 字节区间文本。
    pub fn text_in_range(&self, range: Range<usize>) -> SharedString {
        let start = self.clip(range.start);
        let end = self.clip(range.end);
        if start >= end {
            return SharedString::new_static("");
        }
        SharedString::from(self.text.slice(start..end).to_string())
    }

    /// 把偏移夹到 [0, len] 的合法区间。
    pub fn clip(&self, offset: usize) -> usize {
        offset.min(self.text.len())
    }

    /// 应用一次替换（返回可逆记录）。`range` 需在字符边界上；调用方可能传入落
    /// 在多字节字符中间的偏移（IME 组合/外部坐标换算），先 `clip_offset` 把两端裁到
    /// 字符边界（start 下取整、end 上取整），避免 `text.slice` 非边界 panic。
    pub fn apply_edit(&mut self, range: Range<usize>, new_text: &str) -> Edit {
        let lo = self.clip(range.start).min(self.clip(range.end));
        let hi = self.clip(range.end);
        let range = self.text.clip_offset(lo, Bias::Left)..self.text.clip_offset(hi, Bias::Right);
        self.replace_region(range, new_text)
    }

    /// 整树换装共同内核（前向替换 / 撤销 Rope 回退共用）：O(1) 字段交换 + 版本推进 +
    /// 清「纯尾追加」+ 行宽统计转抽样占位（真全量由后台 `compute_line_stats → apply_stats`
    /// 补齐）。
    fn swap_rope(&mut self, new_text: Rope) {
        self.text = new_text;
        self.version += 1;
        self.tail_append = None; // 整树换装 = 非尾部追加变更（同 `replace_region` 语义）
        // 行宽统计：新全文未做全量重扫 → 抽样占位（O(行数/256)）+ stats_pending，
        // 真全量由后台 `compute_line_stats → apply_stats`（已编辑守卫）O(1) 校正。
        let (mx, hist) = sample_line_stats(&self.text);
        self.max_line_chars = mx;
        self.line_width_histogram = hist;
        self.stats_pending = true;
    }

    /// 大档「find 全部替换」撤销的 **O(1) 整树回退**：把全文直接换回事务保存的旧 Rope
    /// 快照（[`crate::editor::undo::Transaction::revert_text`]），替代 `undo_edit` 对
    /// 大替换重放 `replace_region` 的两次全档行扫（≈4.1s 主线程卡顿）。行宽统计转抽样
    /// 占位由后台补齐，派生状态失效由视图 `undo` 处理。
    pub fn restore_rope_snapshot(&mut self, original: Rope) {
        self.swap_rope(original);
    }

    /// 大档「find 全部替换」后台化路径的**主线程提交**：把整树整体替换为后台线程
    /// 建好的新 Rope（O(1) 字段交换，**绝不做** [`Self::replace_region`] 的应用期两次
    /// 全档行扫——即「旧行宽全扫 + 新行宽全扫」的 O(全部行) 主线程重活，那是大档
    /// replace-all 卡顿根因，见 `tests/find_replace_probe.rs`），行宽统计转**抽样占位**
    /// （`stats_pending`）由既有 `compute_line_stats → apply_stats` 后台补齐（对齐大档
    /// 打开同款通融语义），返回可逆 `Edit`。**Edit 已瘦身**：old/new 近全文（随文档线性
    /// 2× 常驻）**不再随 Edit 保持**——整树 undo/redo 走
    /// [`crate::editor::undo::Transaction`] 的 `revert_text`/`redo_text` Rope 快照（O(1)
    /// Arc），重放几何由 [`crate::editor::undo::ReplaceMeta`] 推导；普通编辑（
    /// [`Self::replace_region`]）的 Edit 文本语义不受影响。调用方（视图
    /// `apply_edit_synced` 同款派生失效，见 `view/document.rs::finish_replace_all_background`）
    /// 负责派生状态定向失效 + 安装撤销记录（含 `attach_revert_text`/`attach_redo_text`/
    /// `attach_replace_meta`）。
    pub fn replace_text_full(&mut self, new_text: Rope, start: usize) -> Edit {
        self.swap_rope(new_text);
        Edit {
            start,
            old_text: SharedString::new_static(""),
            new_text: SharedString::new_static(""),
        }
    }

    /// 撤销：把 `inserted_range` 还原为 `old_text`。
    pub fn undo_edit(&mut self, edit: &Edit) {
        let ir = edit.inserted_range();
        let _ = self.replace_region(ir, edit.old_text.as_ref());
    }

    /// 重做：把 `replaced_range` 重新替换为 `new_text`。
    pub fn redo_edit(&mut self, edit: &Edit) {
        let rr = edit.replaced_range();
        let _ = self.replace_region(rr, edit.new_text.as_ref());
    }

    /// 三操作（apply/undo/redo）共用的核心：取受影响行宽直方图 → 绳替换 → 刷新派生
    /// 行状态 → 版本推进 + 清「纯尾追加」标记。`range` 需在字符边界上（undo/redo 的
    /// 区间由 `Edit` 记录推出，天然合法）。行为零漂移：三个公共入口收敛为薄包装。
    fn replace_region(&mut self, range: Range<usize>, new_text: &str) -> Edit {
        let old_line_a = self.line_of_offset(range.start.min(self.text.len()));
        let old_line_b = self.line_of_offset(range.end.min(self.text.len()));
        // 先捕获受影响旧行的整行宽（行宽直方图需要，替换后这些行可能消失）。
        let old_widths = self.line_widths_in(old_line_a, old_line_b);
        let old = SharedString::from(self.text.slice(range.clone()).to_string());
        self.text.replace(range.clone(), new_text);
        self.version += 1;
        self.tail_append = None; // 编辑/撤销/重做 = 非尾部追加变更，清掉「纯尾追加」标记
        let new_line_b = self.line_of_offset((range.start + new_text.len()).min(self.text.len()));
        self.refresh_lines(old_widths, old_line_a, new_line_b);
        Edit {
            start: range.start,
            old_text: old,
            new_text: new_text.into(),
        }
    }
}

impl fmt::Display for Buffer {
    /// 整篇文本（测试/导出用；O(n) 物化）。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.text)
    }
}

/// 编辑往返抽象断言（apply → undo → redo 三态回放）：`editor`（视图层）的
/// `tests/logic.rs` 跨 crate 复用。拆 crate 后 `#[cfg(test)]` 不能再保留——依赖方
/// 的测试构建里本 crate 以普通依赖编译（cfg(test) 关闭），故改为常编译的
/// `#[doc(hidden)] pub`（沿用仓库「测试支撑跨 crate 用 doc(hidden) pub」姿势）。
#[cfg(test)]
mod tests {
    use super::*;

    /// P1 回归：`apply_edit` 的 clip 只夹长度不裁字符边界（buffer.rs:594），传入落在
    /// 多字节字符中间的区间会让 `text.slice` 非字符边界 panic（IME 中文历史真实发生）。
    /// 修复后 start 下取整、end 上取整到字符边界，正常替换 + undo 往返恢复。
    #[test]
    fn apply_edit_clips_non_char_boundary_range() {
        // "ab中文" 字节布局：a=0..1 b=1..2 中=2..5 文=5..8。
        let mut b = Buffer::new("ab中文");
        // 区间端点 3/7 分别落在「中」「文」中间（非字符边界）——修复前 slice panic。
        let e = b.apply_edit(3..7, "-");
        assert_eq!(b.to_string(), "ab-", "start 下取整、end 上取整到字符边界");
        b.undo_edit(&e);
        assert_eq!(b.to_string(), "ab中文", "undo 应还原");
        // 合法边界区间不受影响。
        let e2 = b.apply_edit(2..5, "X");
        assert_eq!(b.to_string(), "abX文");
        b.undo_edit(&e2);
        // 反向区间（start>end）不得 panic：保持「空区间插入」旧语义。
        let e3 = b.apply_edit(5..2, "!");
        assert_eq!(b.to_string(), "ab!中文");
        b.undo_edit(&e3);
        // 越界区间钳到文本尾（字符边界）。
        let _ = b.apply_edit(3..100, "!");
        assert_eq!(b.to_string(), "ab!");
    }

    #[test]
    fn compute_line_stats_matches_slice_line_reference() {
        // P2 判别式：共享骨架流式行迭代 == 既有「每行 slice_line」参照（撤迁移 = 红）。
        // 覆盖空文档 / 尾幻影 / CRLF(\r 留行内容) / 中文多字节 / 跨叶超长行（Owned）。
        fn reference(rope: &Rope) -> (usize, LineWidthHistogram) {
            let mut hist = LineWidthHistogram::new();
            let mut mx = 0usize;
            for i in 0..rope.lines_len() {
                let line = rope.slice_line(i);
                let units = line.chars().map(char_width_units).sum::<usize>();
                *hist.entry(units).or_insert(0) += 1;
                mx = mx.max(line.chars().count());
            }
            (mx, hist)
        }
        let long = "长".repeat(3000); // 跨 rope 叶（1024 字符/叶）→ 跨块行 Owned 路径
        let cases: Vec<String> = [
            "",
            "a\nb",
            "a\n",
            "中文\r\n尾行\n",
            "x",
            "hello\tworld\nsecond",
            "\n\n",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([format!("{long}\n尾行"), long.clone()])
        .collect();
        for text in &cases {
            let rope = Rope::from_str(text.as_str());
            assert_eq!(
                compute_line_stats(&rope),
                reference(&rope),
                "行宽统计应与 slice_line 参照逐位一致: {text:.60}"
            );
        }
    }
}

#[doc(hidden)]
pub mod test_support {
    use super::*;

    pub fn assert_edit_roundtrip(source: &str, range: Range<usize>, new: &str) {
        let mut b = Buffer::new(source);
        let before = b.to_string();
        let e = b.apply_edit(range.clone(), new);
        let after = b.to_string();
        assert_eq!(
            after,
            format!("{}{}{}", &before[..range.start], new, &before[range.end..]),
            "apply 应等价于直接字符串替换"
        );
        b.undo_edit(&e);
        assert_eq!(b.to_string(), before, "undo 应还原");
        b.redo_edit(&e);
        assert_eq!(b.to_string(), after, "redo 应重放");
    }
}
