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

use super::line_stats::{
    for_each_str_line, DocumentShape, LineMetrics, LinePolicy, LINE_PREFIX_SCAN_CAP_BYTES,
};
use super::rope_ext::{Bias, RopeExt};
pub use super::line_stats::LinePrefixInfo;

/// `from_parts` 精确形状（`DocumentShape::from_rope`）扫描的字节上限（2 MiB）：
/// 超过则改用 O(1) 近似估计，避免大文档装配路径退化为全量扫描。
const FROM_PARTS_EXACT_SHAPE_MAX_BYTES: usize = 2 * 1024 * 1024;
/// `replace_text_keep_id` 精确形状扫描的字节上限（4 MiB）：超过则改用 O(1) 近似估计。
const REPLACE_KEEP_ID_EXACT_SHAPE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// [`sample_line_stats`] 单条采样行的前缀扫描字节上限（64 KiB）：≤ 上限的行保持既有
/// 逐字符精确统计；超长行只扫前缀（裁到字符边界）并按字节比例外推整行，保证整树换装 /
/// 撤销时 `sample_line_stats` 的最坏成本为 O(采样行数 × 64 KiB)，不被超大单行拖成同步全扫。
const LINE_SAMPLE_LINE_SCAN_CAP_BYTES: usize = 64 * 1024;

/// 将前缀指标按字节比例外推到整行并向上取整（乘除走 u128 防溢出；超过 usize 上界饱和）。
fn scale_prefix_metric(prefix_value: usize, prefix_bytes: usize, full_bytes: usize) -> usize {
    let den = (prefix_bytes.max(1)) as u128;
    let num = (prefix_value as u128).saturating_mul(full_bytes as u128);
    usize::try_from(num.div_ceil(den)).unwrap_or(usize::MAX)
}

/// 测试探针（常编译：跨 crate 测试如 shell 构建时 `editor_core` 的 `cfg(test)` 关闭）：
/// [`Buffer::from_parts`] / [`Buffer::replace_text_keep_id`] / [`Buffer::swap_rope`] 自行
/// 精确全扫 `DocumentShape::from_rope` 的次数。打开流水线携带后台算好的形状后应保持
/// 零增量（由 `from_parts_with_shape` / `replace_text_keep_id_with_shape` 接管）。
#[doc(hidden)]
pub static SHAPE_EXACT_SCANS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// `Buffer` 实例唯一 id 发号器（1 起，永不回退）。
///
/// 目的：`set_text`/`set_rope_with_stats`（`reset_document` 级联）整篇替换 Buffer 后
/// version 归零，会撞上上一份文档的缓存键；`id` 作「文档身份」维度 O(1) 判别，替换
/// 后必为新 id → 旧缓存必 miss → 自愈重扫，无需调用方显式清缓存、也无需每帧对
/// 窗口文本重哈希撞键防护（见 `crate::editor::markdown::MarkdownDecor::scan_window`）。
static NEXT_BUFFER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 行修订代际发号器（全局单调、0 保留给越界空戳）：每次整树 reset / 受影响行 splice
/// 取一个新代际。全局发号使 `Buffer::clone` 后两条分支独立编辑（同 doc_id）或不同
/// Buffer 的初始代际也不会撞 generation（LineKey 仍带 doc_id 兜底文档身份）。
static NEXT_LINE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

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

/// 单趟 `ChunkCursor` 同时产出 `(max_line_chars, 行宽直方图, DocumentShape)`：
/// - `(max_line_chars, 直方图)` 与 [`compute_line_stats`] 逐位一致；
/// - `DocumentShape` 与 [`DocumentShape::from_rope`] 逐位一致；
/// - 供后台 shape/stats healing 一次扫描补齐两份派生状态（避免分别扫两遍）。
pub fn compute_line_stats_and_shape(
    rope: &Rope,
) -> (usize, LineWidthHistogram, DocumentShape) {
    let mut hist = LineWidthHistogram::new();
    let mut mx_chars = 0usize;
    let mut shape = DocumentShape::empty();
    for (_, _, line) in crate::rope_ext::ChunkCursor::new(rope, 0, 0) {
        let m = LineMetrics::from_str(line.as_str());
        *hist.entry(m.units).or_insert(0) += 1;
        mx_chars = mx_chars.max(m.chars);
        shape.record_metrics(m);
    }
    (mx_chars, hist, shape)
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
///
/// 单行成本有界：≤ [`LINE_SAMPLE_LINE_SCAN_CAP_BYTES`]（64 KiB）的行保持逐字符精确统计；
/// 更长的采样行只扫 64 KiB 前缀（裁到字符边界）后按字节比例外推，见函数内公式注释，
/// 总成本 O(采样行数 × 64 KiB)，避免 20 MB 单行在整树换装/撤销时触发同步全扫。
/// 可见性：`editor`（视图层）的 `tests/logic.rs` 跨 crate 引用，按「测试支撑 doc(hidden) pub」暴露。
#[doc(hidden)]
pub fn sample_line_stats(rope: &Rope) -> (usize, LineWidthHistogram) {
    let n = rope.lines_len();
    let mut mx_units = 0usize;
    let mut mx_chars = 0usize;
    let mut i = 0usize;
    while i < n {
        let line = rope.slice_line(i);
        let line_bytes = line.len();
        let (units, chars) = if line_bytes <= LINE_SAMPLE_LINE_SCAN_CAP_BYTES {
            // 小/中行：保持既有逐字符精确口径（既有测试与语义零回归）。
            let units = line.chars().map(char_width_units).sum::<usize>();
            let chars = line.chars().count();
            (units, chars)
        } else {
            // 超长行：只扫 64 KiB 前缀（`floor_char_boundary` 裁到字符边界），再按字节比例
            // 外推整行。估算公式（均向上取整、非空行至少 1，避免为 0 导致横向量程坍缩）：
            //   单位数 = max(ceil(prefix_units × line_bytes / prefix_bytes),
            //               prefix_units + (line_bytes - prefix_bytes))
            //   字符数 = max(ceil(prefix_chars × line_bytes / prefix_bytes),
            //               prefix_chars + (line_bytes - prefix_bytes))
            // 第二项是保守下界补偿：剩余每个字节至少按 1 格 ASCII 计（防「前缀全 CJK
            // 单位密度低、余下全是 ASCII」时低估横向量程）；字符数同项为 UTF-8 上界
            // （每个字符 ≥1 字节 ⇒ 剩余字节数 ≥ 剩余字符数）。单位数随后还会统一乘
            // LINE_SAMPLE_SAFETY。单行扫描量 ≤ 上限字节。
            let prefix_end = line.floor_char_boundary(LINE_SAMPLE_LINE_SCAN_CAP_BYTES);
            let prefix = line.slice(..prefix_end);
            let prefix_bytes = prefix.len();
            if prefix_bytes == 0 {
                // 理论兜底（64 KiB 远大于单个 UTF-8 字符最长 4 字节）：按 1 字节 1 格估。
                let est = line_bytes.max(1);
                (est, est)
            } else {
                let prefix_units = prefix.chars().map(char_width_units).sum::<usize>();
                let prefix_chars = prefix.chars().count();
                let rem_bytes = line_bytes.saturating_sub(prefix_bytes);
                let units_by_bytes = scale_prefix_metric(prefix_units, prefix_bytes, line_bytes);
                let tail_min_units = prefix_units.saturating_add(rem_bytes);
                let chars_by_bytes = scale_prefix_metric(prefix_chars, prefix_bytes, line_bytes);
                let tail_max_chars = prefix_chars.saturating_add(rem_bytes);
                (
                    units_by_bytes.max(tail_min_units).max(1),
                    chars_by_bytes.max(tail_max_chars).max(1),
                )
            }
        };
        mx_units = mx_units.max(units);
        mx_chars = mx_chars.max(chars);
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

/// 行级修订戳：一行内容的「身份」。编辑其它行不会改变未受影响行的戳。
///
/// - `generation`：该行最近一次被写入/新建的编辑代际（新 Buffer/整树换装/编辑受影响行
///   分配新代际；`0` 保留给越界行的确定性空戳，永不与真实行相等）。
/// - `ordinal`：同代际内的行序号（初始文档/新建 run 从 base 递增；行号平移时保持原值）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LineStamp {
    pub generation: u64,
    pub ordinal: u64,
}

/// 行缓存键：文档身份（[`Buffer::id`]）+ 行级修订戳。
///
/// 键包含 `doc_id` 使整篇换文档（新 id）天然不与旧文档条目撞键；`stamp` 使编辑其它行
/// 时未受影响的 prefix/suffix 行（即使行号平移）保持同一键，行级缓存得以跨编辑复用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LineKey {
    pub doc_id: u64,
    pub stamp: LineStamp,
}

/// 行修订索引的一段「同代际连续行」：
/// `stamp(row) = (generation, ordinal_base + (row - start))`（`start <= row < end`）。
///
/// 行号平移时只改 `start/end`，`ordinal_base` 保持不变（原戳随行平移），因此 suffix 行
/// 移动后戳逐位不变；范围切在 run 中间时 suffix 新 run 的 `ordinal_base` 取被切首行的旧戳。
#[derive(Clone, Copy, Debug)]
struct LineRun {
    start: usize,
    end: usize,
    generation: u64,
    ordinal_base: u64,
}

impl LineRun {
    fn stamp(&self, row: usize) -> LineStamp {
        LineStamp {
            generation: self.generation,
            ordinal: self.ordinal_base + (row - self.start) as u64,
        }
    }
}

/// 行级修订索引：按行号维护 `LineRun` 序列（按 `start` 升序、连续覆盖 `0..line_count`）。
///
/// 查找 O(log runs)（二分）；编辑 splice 只重建受影响的 prefix/fresh/suffix 段（suffix 段
/// 行号整体平移 `delta`）。初始文档/整树换装分配新 generation 覆盖全部行（保守作废）。
#[derive(Clone, Debug)]
struct LineRevisionIndex {
    runs: Vec<LineRun>,
    line_count: usize,
}

impl LineRevisionIndex {
    fn new(line_count: usize) -> Self {
        let mut idx = Self {
            runs: Vec::new(),
            line_count: 0,
        };
        idx.reset(line_count);
        idx
    }

    fn alloc_generation() -> u64 {
        // 0 保留给越界空戳：正常从 1 起单调递增，绝不发 0（回绕兜底跳过）。
        let mut g = NEXT_LINE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if g == 0 {
            g = NEXT_LINE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        g
    }

    /// 整树重置：所有行分配同一新代际（保守作废全部行身份）。
    fn reset(&mut self, line_count: usize) {
        let generation = Self::alloc_generation();
        self.runs.clear();
        if line_count > 0 {
            self.runs.push(LineRun {
                start: 0,
                end: line_count,
                generation,
                ordinal_base: 0,
            });
        }
        self.line_count = line_count;
    }

    fn stamp_at(&self, row: usize) -> Option<LineStamp> {
        if row >= self.line_count || self.runs.is_empty() {
            return None;
        }
        let idx = self.runs.partition_point(|r| r.start <= row);
        let run = self.runs.get(idx.checked_sub(1)?)?;
        (row < run.end).then(|| run.stamp(row))
    }

    /// 相邻 run 若同代际且 ordinal 连续则合并（空 splice / 边界切割后保持 run 数最小）。
    fn push_run(runs: &mut Vec<LineRun>, run: LineRun) {
        if run.start >= run.end {
            return;
        }
        if let Some(last) = runs.last_mut()
            && last.end == run.start
            && last.generation == run.generation
            && last.ordinal_base + (last.end - last.start) as u64 == run.ordinal_base
        {
            last.end = run.end;
            return;
        }
        runs.push(run);
    }

    /// 用 `new_count` 个新代际行替换旧行区间 `[old_a, old_b)`（`old_a..=old_b` 半开）：
    /// - `[0, old_a)` 各行戳不变；
    /// - 新行 `[old_a, old_a + new_count)` 分配同一新代际；
    /// - 旧行 `[old_b, line_count)` 平移 `delta = new_count - (old_b - old_a)` 行，戳逐位不变
    ///   （suffix run 的 `start/end` 平移、`ordinal_base` 保持被切处旧戳）。
    fn splice(&mut self, old_a: usize, old_b: usize, new_count: usize) {
        let old_a = old_a.min(self.line_count);
        let old_b = old_b.min(self.line_count).max(old_a);
        let removed = old_b - old_a;
        let delta = new_count as isize - removed as isize;
        let new_line_count = self.line_count - removed + new_count;
        let fresh_generation = (new_count > 0).then(Self::alloc_generation);
        let mut rebuilt: Vec<LineRun> = Vec::with_capacity(self.runs.len() + 2);
        // prefix：完全在 old_a 之前的 run + 跨 old_a 的 run 的前半段。
        for run in &self.runs {
            if run.end <= old_a {
                Self::push_run(&mut rebuilt, *run);
            } else if run.start < old_a {
                Self::push_run(
                    &mut rebuilt,
                    LineRun {
                        start: run.start,
                        end: old_a,
                        generation: run.generation,
                        ordinal_base: run.ordinal_base,
                    },
                );
                break;
            } else {
                break;
            }
        }
        // fresh：受影响/新建行统一一个全新代际。
        if let Some(generation) = fresh_generation {
            Self::push_run(
                &mut rebuilt,
                LineRun {
                    start: old_a,
                    end: old_a + new_count,
                    generation,
                    ordinal_base: 0,
                },
            );
        }
        // suffix：跨 old_b 的 run 后半段（ordinal_base 取被切首行旧戳）+ 其后整段平移。
        for run in &self.runs {
            if run.end <= old_b {
                continue;
            }
            if run.start < old_b {
                let ordinal_base = run.ordinal_base + (old_b - run.start) as u64;
                let new_start = (old_b as isize + delta) as usize;
                let new_end = (run.end as isize + delta) as usize;
                Self::push_run(
                    &mut rebuilt,
                    LineRun {
                        start: new_start,
                        end: new_end,
                        generation: run.generation,
                        ordinal_base,
                    },
                );
            } else {
                let new_start = (run.start as isize + delta) as usize;
                let new_end = (run.end as isize + delta) as usize;
                Self::push_run(
                    &mut rebuilt,
                    LineRun {
                        start: new_start,
                        end: new_end,
                        generation: run.generation,
                        ordinal_base: run.ordinal_base,
                    },
                );
            }
        }
        self.runs = rebuilt;
        self.line_count = new_line_count;
        debug_assert_eq!(
            self.runs.first().map(|r| r.start),
            (new_line_count > 0).then_some(0)
        );
        debug_assert_eq!(
            self.runs.last().map(|r| r.end),
            (new_line_count > 0).then_some(new_line_count)
        );
        debug_assert!(self.runs.windows(2).all(|w| w[0].end == w[1].start));
    }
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
    /// 文档形状（行数、最长行字节/字符数、各类行计数）：编辑路径增量精确维护；
    /// 超大文档经 `from_parts`/`replace_text_keep_id` 装配时可能为 O(1) 近似估计
    /// （`DocumentShape::is_estimated() == true`），后续由后台精确实测结果经
    /// [`Self::apply_shape`]/[`Self::apply_stats_with_shape`]（不推进版本）无缝替换。
    /// 注意：近似形状在 heal 之前发生增量编辑会继续漂移且仍保持 estimated 标记
    /// （见 [`DocumentShape::estimate_for_parts`]）；不在大档打开路径引入同步全扫。
    shape: DocumentShape,
    /// 行级修订索引：维护逐行 [`LineStamp`]（行缓存键的失效粒度；见 [`LineKey`]）。
    /// 与 `version` 并存：`version` 仍是高亮/find/全局会话的版本门控，行级缓存改用本索引。
    line_revision: LineRevisionIndex,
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
        let text = Rope::from("");
        let line_revision = LineRevisionIndex::new(text.lines_len());
        Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: BTreeMap::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
            // 空 Rope 按行口径含 1 个空行（与 `DocumentShape::from_rope(&Rope::from(""))` 一致）。
            shape: DocumentShape::from_str(""),
            line_revision,
        }
    }
}

impl Buffer {
    /// 以文本创建缓冲。大文档（> [`LINE_STATS_FULL_MAX_LINES`] 行）走抽样占位 +
    /// `stats_pending`，真统计由后台 `compute_line_stats → apply_stats` 校正——不再在
    /// 构造线程同步全量扫描（126MB/3.29M 行 open 卡死根因，见 [`recompute_max_line`]）。
    pub fn new(source: impl AsRef<str>) -> Self {
        let text = Rope::from(source.as_ref());
        let line_revision = LineRevisionIndex::new(text.lines_len());
        let mut b = Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: BTreeMap::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
            shape: DocumentShape::empty(),
            line_revision,
        };
        b.recompute_max_line();
        b
    }

    /// 已经存在 Rope 时直接接管（避免一次整篇拷贝）。大文档同 [`Self::new`] 的抽样占位
    /// 口径（构造线程零全量扫描）。
    pub fn from_rope(text: Rope) -> Self {
        let line_revision = LineRevisionIndex::new(text.lines_len());
        let mut b = Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars: 0,
            line_width_histogram: LineWidthHistogram::new(),
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
            shape: DocumentShape::empty(),
            line_revision,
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
        // 小文档精确全扫形状；大文档（>2 MiB）走 O(1) 近似估计，保持装配路径零全扫。
        let shape = if text.len() <= FROM_PARTS_EXACT_SHAPE_MAX_BYTES {
            SHAPE_EXACT_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            DocumentShape::from_rope(&text)
        } else {
            DocumentShape::estimate_for_parts(text.lines_len(), max_line_chars)
        };
        Self::from_parts_with_shape(text, max_line_chars, line_width_histogram, shape)
    }

    /// 同 [`Self::from_parts`]，但**直接接管调用方提供的文档形状**（不再在构造线程
    /// 扫描/估计）：供打开流水线把后台算好的 `DocumentShape` 带到 `Buffer`。
    /// 要求 `shape` 与 `text` 严格对应（否则长行分类/行数查询失真）。
    pub fn from_parts_with_shape(
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: LineWidthHistogram,
        shape: DocumentShape,
    ) -> Self {
        let line_revision = LineRevisionIndex::new(text.lines_len());
        Self {
            text,
            version: 0,
            id: NEXT_BUFFER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            max_line_chars,
            line_width_histogram,
            tail_append: None,
            stats_pending: false,
            find_no_special_fold: None,
            shape,
            line_revision,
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

    /// 后台精确实测完成后替换文档形状（**不推进版本**、不影响撤销栈/行宽统计）。
    /// 供打开流水线在 `from_parts`/`replace_text_keep_id` 的近似形状之后补齐真值，
    /// 也用于 heal 近似形状经增量编辑后的漂移（精确形状 `is_estimated() == false`）。
    pub fn apply_shape(&mut self, shape: DocumentShape) {
        self.shape = shape;
    }

    /// 一次性应用后台真统计（行宽 + 文档形状）：等价先 [`Self::apply_stats`] 再
    /// [`Self::apply_shape`]，语义与原子性一致（不推进版本）。
    pub fn apply_stats_with_shape(
        &mut self,
        max_line_chars: usize,
        line_width_histogram: LineWidthHistogram,
        shape: DocumentShape,
    ) {
        self.apply_stats(max_line_chars, line_width_histogram);
        self.apply_shape(shape);
    }

    /// 文档形状（行数、最长行字节/字符数、各类行计数）。
    /// 若 `shape().is_estimated()` 为真，说明当前为 O(1) 近似/增量漂移值，可由后台
    /// 精确统计经 [`Self::apply_stats_with_shape`] heal（不推进版本）。
    pub fn shape(&self) -> &DocumentShape {
        &self.shape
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
        // 形状：≤4 MiB 精确全扫；超过则 O(1) 近似估计（后续可由 `apply_shape` 替换真值）。
        let shape = if text.len() <= REPLACE_KEEP_ID_EXACT_SHAPE_MAX_BYTES {
            SHAPE_EXACT_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            DocumentShape::from_rope(&text)
        } else {
            DocumentShape::estimate_for_parts(text.lines_len(), max_line_chars)
        };
        self.replace_text_keep_id_with_shape(
            text,
            max_line_chars,
            line_width_histogram,
            tail_append_row,
            shape,
        );
    }

    /// 同 [`Self::replace_text_keep_id`]，但**直接接管调用方提供的文档形状**（不再在
    /// 换装线程扫描/估计）：供打开流水线把后台算好的 EOF 精确 `DocumentShape` 带入
    /// `Buffer`（包括 1MiB/23MB/24MB 等大文件，UI 线程零形状扫描）。
    /// 要求 `shape` 与 `text` 严格对应。
    pub fn replace_text_keep_id_with_shape(
        &mut self,
        text: Rope,
        max_line_chars: usize,
        line_width_histogram: LineWidthHistogram,
        tail_append_row: usize,
        shape: DocumentShape,
    ) {
        let old_line_count = self.line_count();
        self.text = text;
        self.version += 1;
        // 行级修订：整篇换装但保留 id（尾追加语义）——仅保留前缀已知未变行：
        // `[0, min(tail_append_row, old_line_count-1))` 保持原戳；其余行（含必被续写/替换的
        // 旧末行与全部新增行）分配新代际。新行数更短时按新行数截断保留前缀。
        let new_line_count = self.text.lines_len();
        let preserved = tail_append_row
            .min(old_line_count.saturating_sub(1))
            .min(new_line_count);
        self.line_revision
            .splice(preserved, old_line_count, new_line_count - preserved);
        self.max_line_chars = max_line_chars;
        self.line_width_histogram = line_width_histogram;
        // 视作「纯尾追加运行」（与 `append_chunk` 同款语义，供高亮器 A0 门控）：
        // 自本版本起「新增内容」都在挂载首块行数之后；首块已解析窗口内容未变。
        self.tail_append = Some((self.version, tail_append_row));
        // 换装整篇时统计由调用方（后台算好）精确提供 → 退出占位态。
        self.stats_pending = false;
        self.shape = shape;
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
            // 形状增量更新：受影响行 = 旧末行（可能被续写）..新末行。先移除旧末行度量，
            // 再把新块首行与旧末行度量相加（字节/字符/宽度单位可加），其余新行直接测量。
            let old_last_row = start_row.saturating_sub(1);
            let prev_last = LineMetrics::from_rope_line(&self.text, old_last_row);
            self.shape.remove_metrics(prev_last);
            self.text.insert(self.text.len(), text);
            self.version += 1;
            // 行级修订：尾部追加只影响「旧末行（被续写或原幻影空行）+ 新增行」。
            // 行号 < old_last_row 的行戳全部保留；旧末行与追加新行分配新代际。
            let new_line_count = self.text.lines_len();
            self.line_revision.splice(
                old_last_row,
                start_row,
                new_line_count.saturating_sub(old_last_row),
            );
            self.tail_append = Some(match self.tail_append {
                Some((sv, sr)) => (sv, sr.min(start_row)),
                None => (self.version, start_row),
            });
            let mut first = true;
            for_each_str_line(text, |line| {
                if first {
                    first = false;
                    self.shape
                        .record_metrics(prev_last.concat(LineMetrics::from_str(line)));
                } else {
                    self.shape.record_line(line);
                }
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

    /// `[a, b]` 各行的度量 collect（替换前捕获旧行度量：同时服务行宽直方图与文档形状；
    /// 注意替换后这些行可能消失）。
    fn line_metrics_in(&self, a: usize, b: usize) -> Vec<LineMetrics> {
        (a..=b)
            .map(|i| LineMetrics::from_rope_line(&self.text, i))
            .collect()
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

    /// 编辑后的行宽直方图 / 文档形状维护 + `max_line_chars`（只增不减）：先减被替换
    /// 旧行的整行度量（`old_metrics` 须在替换前捕获），再加新行
    /// `[old_line_a, new_line_b]` 的整行度量。行宽全用**整行**口径（边界被部分覆盖
    /// 的行也要整体换新）；单次行扫描同时更新直方图与形状（避免二次扫描）。
    fn refresh_lines(
        &mut self,
        old_metrics: Vec<LineMetrics>,
        old_line_a: usize,
        new_line_b: usize,
    ) {
        for m in &old_metrics {
            self.remove_line_width(m.units);
            self.shape.remove_metrics(*m);
        }
        let mut mx_chars = self.max_line_chars;
        for i in old_line_a..=new_line_b {
            let m = LineMetrics::from_rope_line(&self.text, i);
            self.add_line_width(m.units);
            mx_chars = mx_chars.max(m.chars);
            self.shape.record_metrics(m);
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
            // 大文档抽样路径：形状用 O(1) 近似估计（精确形状由后续后台结果经 apply_shape 补）。
            self.shape = DocumentShape::estimate_for_parts(self.text.lines_len(), mx);
            self.stats_pending = true;
        } else {
            let (mx, hist, shape) = compute_line_stats_and_shape(&self.text);
            self.line_width_histogram = hist;
            self.max_line_chars = mx;
            self.shape = shape;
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

    /// 某逻辑行的修订戳（O(log runs)）。编辑其它行时未受影响行（含行号平移的 suffix）
    /// 保持原戳；受影响/新建行分配新代际。
    ///
    /// 越界行返回确定性空戳 `LineStamp { generation: 0, ordinal: row as u64 }`（generation
    /// 0 永不分配给真实行，故与任何真实行键失配；调用方正常只传有效行）。
    pub fn line_stamp(&self, row: usize) -> LineStamp {
        self.line_revision
            .stamp_at(row)
            .unwrap_or(LineStamp {
                generation: 0,
                ordinal: row as u64,
            })
    }

    /// 某逻辑行的行级缓存键（文档 id + 行修订戳，O(log runs)）。行级缓存（行内容/行宽/
    /// 断行/同词 memo/sticky）用它替代全局 `version()` 作键，使编辑一行只失效受影响行。
    pub fn line_key(&self, row: usize) -> LineKey {
        LineKey {
            doc_id: self.id,
            stamp: self.line_stamp(row),
        }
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

    /// 行内容字符数（Unicode 标量，零拷贝遍历 `RopeSlice`，不物化整行 `String`；
    /// 越界行按空行计 0）。
    pub fn line_char_count(&self, line: usize) -> usize {
        self.text.slice_line(line).chars().count()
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

    /// 把「行内字符列」换算回字节偏移（越界夹到行尾；O(log n) ropey 字符↔字节换算）。
    /// 语义与逐字符累加完全一致：列落在行内字符数内 → 该字符起点的行内字节偏移；
    /// 列 ≥ 行字符数 → 行尾字节偏移（不含换行符）。
    pub fn offset_for_char_column(&self, line: usize, column: usize) -> usize {
        let line = line.min(self.line_count().saturating_sub(1));
        let ls = self.line_start(line);
        let le = self.line_end(line);
        let slice = self.text.slice(ls..le);
        let column = column.min(slice.len_chars());
        ls + slice.char_to_byte_idx(column)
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

    /// 截取某行内字节区间 `range` 的文本（行内容口径：含 `\r`、不含 `\n`）。
    ///
    /// 语义：行越界返回空串；区间端点先夹到 `[0, line_len]`，再裁到字符边界
    /// （start 向下取整、end 向上取整，使用 `RopeSlice::floor/ceil_char_boundary`），
    /// 起止相交/为空返回空串。只切片请求区间，不物化整行 `String`（先 `slice_line`
    /// 再按区间切片）。
    pub fn line_text_range(&self, row: usize, range: Range<usize>) -> SharedString {
        if row >= self.text.lines_len() {
            return SharedString::new_static("");
        }
        let line = self.text.slice_line(row);
        let len = line.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return SharedString::new_static("");
        }
        let start = line.floor_char_boundary(start);
        let end = line.ceil_char_boundary(end);
        if start >= end {
            return SharedString::new_static("");
        }
        SharedString::from(line.slice(start..end).to_string())
    }

    /// 行首信息（不分配整行 `String`：直接在 `slice_line` 上按字符扫描）。
    ///
    /// 语义与旧 `fold::leading_indent` + `str::trim_start` 对齐（见 [`LinePrefixInfo`]）：
    /// - `leading_ws_bytes`/`leading_ws_units`：**只统计行首连续 ASCII 空格/Tab**
    ///   （`' '`、`'\t'`；U+3000、NBSP、`'\r'` 等不计），units 按空格=1、Tab=4；
    /// - `first_non_ws_byte`/`is_blank`：按 `char::is_whitespace`（与 `trim_start` 一致；
    ///   `'\r'` 计入空白，CRLF 空行内容 `"\r"` 为 blank），`first_non_ws_byte` 为首个
    ///   非空白字符的字节偏移；
    /// - Extreme 行（> [`LinePolicy::EXTREME_LINE_MIN_BYTES`] 字节）只扫描前
    ///   [`LINE_PREFIX_SCAN_CAP_BYTES`] 字节；到上限仍全为空白 → `truncated = true`、
    ///   `is_blank = true`、`first_non_ws_byte = None`（确定性降级，计数据实停在上限），
    ///   不再扫描整行。Normal/Long 行始终精确全扫（`truncated = false`）。
    /// 越界行按空行处理（blank）。
    pub fn line_prefix_info(&self, row: usize) -> LinePrefixInfo {
        if row >= self.text.lines_len() {
            return LinePrefixInfo {
                is_blank: true,
                ..Default::default()
            };
        }
        let line = self.text.slice_line(row);
        let len = line.len();
        let limit = if LinePolicy::is_extreme(len) {
            LINE_PREFIX_SCAN_CAP_BYTES
        } else {
            usize::MAX
        };
        let mut leading_ws_bytes = 0usize;
        let mut leading_ws_units = 0usize;
        let mut indent_open = true;
        let mut byte = 0usize;
        for ch in line.chars() {
            let ch_bytes = ch.len_utf8();
            if byte.saturating_add(ch_bytes) > limit {
                // Extreme 行到达前缀上限：确定性降级（不继续读剩余字节）。
                return LinePrefixInfo {
                    leading_ws_bytes,
                    leading_ws_units,
                    first_non_ws_byte: None,
                    is_blank: true,
                    truncated: true,
                };
            }
            if ch.is_whitespace() {
                if indent_open {
                    match ch {
                        ' ' => {
                            leading_ws_bytes += 1;
                            leading_ws_units += 1;
                        }
                        '\t' => {
                            leading_ws_bytes += 1;
                            leading_ws_units += 4;
                        }
                        _ => indent_open = false,
                    }
                }
                byte += ch_bytes;
            } else {
                return LinePrefixInfo {
                    leading_ws_bytes,
                    leading_ws_units,
                    first_non_ws_byte: Some(byte),
                    is_blank: false,
                    truncated: false,
                };
            }
        }
        LinePrefixInfo {
            leading_ws_bytes,
            leading_ws_units,
            first_non_ws_byte: None,
            is_blank: true,
            truncated: false,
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
    /// 清「纯尾追加」+ 行宽统计转**有界**抽样占位（单采样行最多扫 64 KiB 前缀外推，
    /// 真全量由后台 `compute_line_stats → apply_stats` 补齐）；形状扫描同时受行数阈值
    /// 与 4 MiB 字节上限约束，避免超大单行同步全扫。
    fn swap_rope(&mut self, new_text: Rope) {
        self.text = new_text;
        self.version += 1;
        self.tail_append = None; // 整树换装 = 非尾部追加变更（同 `replace_region` 语义）
        // 整树换装（restore_rope_snapshot / replace_text_full）无编辑元数据可定位未变行 →
        // 保守作废全部行身份：全部行分配新代际（含内容逐位相同的情况）。
        self.line_revision.reset(self.text.lines_len());
        // 行宽统计：新全文未做全量重扫 → 抽样占位（O(行数/256)）+ stats_pending，
        // 真全量由后台 `compute_line_stats → apply_stats`（已编辑守卫）O(1) 校正。
        let (mx, hist) = sample_line_stats(&self.text);
        self.max_line_chars = mx;
        self.line_width_histogram = hist;
        self.stats_pending = true;
        // 形状：仅「行数 ≤ 全量阈值 且 总字节 ≤ 4 MiB」才精确全扫；任一越限即 O(1) 近似
        // 估计（后台可 apply_shape/stats heal）。字节上限与 replace_text_keep_id 对齐，
        // 堵住「单行超大（如 20 MB 单行）行数=1 过阈值却仍触发 from_rope 全扫」的同步卡顿。
        let lines = self.text.lines_len();
        self.shape = if lines <= LINE_STATS_FULL_MAX_LINES
            && self.text.len() <= REPLACE_KEEP_ID_EXACT_SHAPE_MAX_BYTES
        {
            SHAPE_EXACT_SCANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            DocumentShape::from_rope(&self.text)
        } else {
            DocumentShape::estimate_for_parts(lines, mx)
        };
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
        // 先捕获受影响旧行的整行度量（行宽直方图/文档形状都需要，替换后这些行可能消失）。
        let old_metrics = self.line_metrics_in(old_line_a, old_line_b);
        let old = SharedString::from(self.text.slice(range.clone()).to_string());
        self.text.replace(range.clone(), new_text);
        self.version += 1;
        self.tail_append = None; // 编辑/撤销/重做 = 非尾部追加变更，清掉「纯尾追加」标记
        let new_line_b = self.line_of_offset((range.start + new_text.len()).min(self.text.len()));
        // 行级修订：旧受影响行 `[old_line_a, old_line_b]` 被新行 `[old_line_a, new_line_b]`
        // 替换——prefix 行戳保留；suffix 行（> old_line_b）随行号整体平移但戳逐位保留；
        // 受影响/新建行分配新代际。
        self.line_revision.splice(
            old_line_a,
            old_line_b + 1,
            new_line_b.saturating_sub(old_line_a) + 1,
        );
        self.refresh_lines(old_metrics, old_line_a, new_line_b);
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

    /// 单趟 `compute_line_stats_and_shape` 与独立参照 `compute_line_stats` +
    /// `DocumentShape::from_rope` 逐位一致。
    #[test]
    fn compute_line_stats_and_shape_matches_separate_references() {
        let long = "长".repeat(3000);
        let cases: Vec<String> = [
            "",
            "a\nb",
            "a\n",
            "中文\r\n尾行\n",
            "hello\tworld\nsecond",
            "\n\n",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([format!("{long}\n尾行"), long.clone()])
        .collect();
        for text in &cases {
            let rope = Rope::from_str(text.as_str());
            let (mx, hist, shape) = compute_line_stats_and_shape(&rope);
            assert_eq!(
                (mx, hist),
                compute_line_stats(&rope),
                "stats 应与 compute_line_stats 逐位一致: {text:.60}"
            );
            assert_eq!(
                shape,
                DocumentShape::from_rope(&rope),
                "shape 应与 DocumentShape::from_rope 逐位一致: {text:.60}"
            );
            assert!(!shape.is_estimated());
        }
    }

    /// 近似形状带 estimated 标记；增量编辑保持标记（可能漂移）；精确统计经
    /// apply_stats_with_shape 后标记清除且与 from_rope 一致（heal 路径）。
    #[test]
    fn estimated_shape_flag_survives_edit_and_heals_with_exact_stats() {
        assert!(!DocumentShape::from_str("a").is_estimated());
        assert!(DocumentShape::estimate_for_parts(3, 10).is_estimated());

        let big = "x".repeat(FROM_PARTS_EXACT_SHAPE_MAX_BYTES + 1);
        let rope = Rope::from(big.as_str());
        let (mx, hist) = compute_line_stats(&rope);
        let mut b = Buffer::from_parts(rope.clone(), mx, hist);
        assert!(
            b.shape().is_estimated(),
            ">2MiB from_parts 走 O(1) 近似估计形状"
        );
        let e = b.apply_edit(0..1, "y");
        assert!(
            b.shape().is_estimated(),
            "近似形状经增量编辑后仍保持 estimated（漂移由 heal 修正）"
        );
        b.undo_edit(&e);

        let (mx2, hist2, exact_shape) = compute_line_stats_and_shape(&rope);
        b.apply_stats_with_shape(mx2, hist2, exact_shape);
        assert!(!b.shape().is_estimated(), "精确形状 heal 后清除 estimated");
        assert_eq!(b.shape(), &DocumentShape::from_rope(&rope));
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

    fn assert_shape_matches_fresh(b: &Buffer) {
        assert_eq!(
            b.shape(),
            &DocumentShape::from_rope(b.text()),
            "增量形状应与精确全扫逐位一致: {:?}",
            b.to_string()
        );
    }

    #[test]
    fn shape_matches_fresh_across_mutation_paths() {
        let b = Buffer::default();
        assert_shape_matches_fresh(&b);

        let mut b = Buffer::new("first\n中文行\r\nlast");
        assert_shape_matches_fresh(&b);

        let e = b.apply_edit(0..5, "changed\nwith\nnewlines");
        assert_shape_matches_fresh(&b);
        b.undo_edit(&e);
        assert_shape_matches_fresh(&b);
        b.redo_edit(&e);
        assert_shape_matches_fresh(&b);

        // 删除整篇（范围越界夹取）/ 撤销
        let end = b.len();
        let e2 = b.apply_edit(0..end, "");
        assert_shape_matches_fresh(&b);
        b.undo_edit(&e2);
        assert_shape_matches_fresh(&b);

        // 多字节/emoji + 改行
        let e3 = b.apply_edit(0..10, "😀\r\n新");
        assert_shape_matches_fresh(&b);
        b.undo_edit(&e3);
        assert_shape_matches_fresh(&b);

        // replace_text_keep_id：保留 id、版本 +1、形状精确
        let mut k = Buffer::new("x");
        let id = k.id();
        let rope = Rope::from("keep\nid\n形状");
        let (mx, hist) = compute_line_stats(&rope);
        k.replace_text_keep_id(rope, mx, hist, 1);
        assert_eq!(k.id(), id);
        assert_eq!(k.version(), 1);
        assert_shape_matches_fresh(&k);

        // restore_rope_snapshot / replace_text_full
        let mut s = Buffer::new("orig\nlines");
        s.restore_rope_snapshot(Rope::from("restored\n中文\n"));
        assert_shape_matches_fresh(&s);
        let _ = s.replace_text_full(Rope::from("full\nreplace\nshape"), 0);
        assert_shape_matches_fresh(&s);
    }

    #[test]
    fn append_chunk_updates_shape_incrementally() {
        let mut b = Buffer::new("abc");
        assert_shape_matches_fresh(&b);

        b.append_chunk("def\nghi", 0, LineWidthHistogram::new());
        assert_eq!(b.to_string(), "abcdef\nghi");
        assert_shape_matches_fresh(&b);

        b.append_chunk("\n", 0, LineWidthHistogram::new());
        assert_shape_matches_fresh(&b);

        b.append_chunk("next\nlines\n", 0, LineWidthHistogram::new());
        assert_shape_matches_fresh(&b);

        // 旧尾行是尾幻影空行时追加
        let mut b2 = Buffer::new("head\n");
        assert_shape_matches_fresh(&b2);
        b2.append_chunk("tail\n", 0, LineWidthHistogram::new());
        assert_shape_matches_fresh(&b2);
        // 空块不改内容/形状
        b2.append_chunk("", 0, LineWidthHistogram::new());
        assert_shape_matches_fresh(&b2);

        // 空文档追加
        let mut b3 = Buffer::new("");
        b3.append_chunk("abc", 0, LineWidthHistogram::new());
        assert_shape_matches_fresh(&b3);
    }

    #[test]
    fn from_parts_shape_exact_for_small_and_estimated_for_large() {
        let rope = Rope::from("small\n中文\r\n");
        let (mx, hist) = compute_line_stats(&rope);
        let b = Buffer::from_parts(rope, mx, hist);
        assert_shape_matches_fresh(&b);

        let big_chars = FROM_PARTS_EXACT_SHAPE_MAX_BYTES + 1;
        let big = "x".repeat(big_chars);
        let rope = Rope::from(big.as_str());
        let b = Buffer::from_parts(rope, big_chars, LineWidthHistogram::new());
        let expected = DocumentShape::estimate_for_parts(1, big_chars);
        assert_eq!(b.shape(), &expected);
        assert!(b.shape().has_extreme_lines());
    }

    /// 整树换装（replace_text_full / restore_rope_snapshot）对 >4 MiB 单行：
    /// 走 O(1) 近似形状（estimated=true、stats_pending=true、横向量程非 0），
    /// 不得触发 DocumentShape::from_rope 精确全扫（SHAPE_EXACT_SCANS 零增量）。
    #[test]
    fn swap_rope_large_single_line_uses_estimated_shape_without_exact_scan() {
        let big = "a".repeat(REPLACE_KEEP_ID_EXACT_SHAPE_MAX_BYTES + 1);
        let rope = Rope::from(big.as_str());
        let mut b = Buffer::new("x");
        let scans_before = SHAPE_EXACT_SCANS.load(std::sync::atomic::Ordering::Relaxed);

        let _ = b.replace_text_full(rope.clone(), 0);
        assert_eq!(b.line_count(), 1, "单行 Rope 行数为 1");
        assert!(b.shape().is_estimated(), ">4 MiB 整树换装必须走近似形状");
        assert!(b.stats_pending(), "统计保持抽样占位待后台补齐");
        assert!(b.max_line_units() > 0, "横向量程估计必须非 0");
        assert_eq!(
            SHAPE_EXACT_SCANS.load(std::sync::atomic::Ordering::Relaxed),
            scans_before,
            "replace_text_full 不得触发精确形状全扫"
        );

        b.restore_rope_snapshot(rope);
        assert_eq!(b.line_count(), 1);
        assert!(b.shape().is_estimated(), ">4 MiB 快照回退必须走近似形状");
        assert!(b.stats_pending());
        assert!(b.max_line_units() > 0);
        assert_eq!(
            SHAPE_EXACT_SCANS.load(std::sync::atomic::Ordering::Relaxed),
            scans_before,
            "restore_rope_snapshot 不得触发精确形状全扫"
        );
    }

    /// sample_line_stats 超长行只扫有界前缀并保守外推（非 0、不 panic、UTF-8 边界安全）；
    /// ≤ 上限的短行仍逐字符精确（与既有语义一致）。
    #[test]
    fn sample_line_stats_bounded_for_huge_line_and_exact_for_short() {
        // 短行：精确口径（8 格 / 8 字符）。
        let rope = Rope::from("zzzzzzzz\nxy\nhi\n");
        let (mx_chars, hist) = sample_line_stats(&rope);
        assert_eq!(mx_chars, 8);
        let est = *hist.keys().next_back().expect("短行有估计值");
        assert_eq!(est, ((8.0 * LINE_SAMPLE_SAFETY).ceil()) as usize);

        // 2 MiB ASCII 单行：仅扫 64 KiB 前缀，按比例外推得到整行长度（非 0）。
        let ascii_bytes = 2 * 1024 * 1024;
        assert!(ascii_bytes > LINE_SAMPLE_LINE_SCAN_CAP_BYTES);
        let ascii = "a".repeat(ascii_bytes);
        let rope = Rope::from(ascii.as_str());
        let (mx_chars, hist) = sample_line_stats(&rope);
        assert_eq!(
            mx_chars, ascii_bytes,
            "ASCII 长行按前缀比例外推为整行字符数"
        );
        let est = *hist.keys().next_back().expect("长行必须有横向量程估计");
        assert_eq!(
            est,
            ((ascii_bytes as f32 * LINE_SAMPLE_SAFETY).ceil() as usize).max(ascii_bytes),
            "单位估计 = 整行宽 × 安全系数（向上取整）"
        );

        // 跨 64 KiB 边界的 CJK 长行（3 字节/字符，前缀末端会落在字符中间）：
        // 必须裁到字符边界且估算值非 0、不低于真实宽（2 格/字符）。
        let cjk_chars = 64 * 1024;
        let cjk = "中".repeat(cjk_chars);
        let rope = Rope::from(cjk.as_str());
        let (mx_chars, hist) = sample_line_stats(&rope);
        assert!(
            mx_chars >= cjk_chars,
            "CJK 长行字符估计非 0 且保守: {mx_chars}"
        );
        let est = *hist.keys().next_back().expect("CJK 长行有横向量程估计");
        assert!(
            est >= cjk_chars * 2,
            "CJK 长行单位估计不得低于真实宽度 2×字符数: est={est}"
        );
    }

    #[test]
    fn apply_shape_does_not_bump_version() {
        let mut b = Buffer::new("a\nb");
        let version = b.version();
        let shape = DocumentShape::estimate_for_parts(3, 100);
        b.apply_shape(shape.clone());
        assert_eq!(b.version(), version);
        assert_eq!(b.shape(), &shape);
        b.apply_stats_with_shape(100, LineWidthHistogram::new(), shape.clone());
        assert_eq!(b.version(), version);
        assert_eq!(b.shape(), &shape);
    }

    #[test]
    fn line_text_range_clips_to_line_and_char_boundaries() {
        let b = Buffer::new("abcdef\nsecond");
        assert_eq!(b.line_text_range(0, 1..4).to_string(), "bcd");
        assert_eq!(b.line_text_range(0, 0..100).to_string(), "abcdef");
        assert_eq!(b.line_text_range(0, 4..2).to_string(), "");
        assert_eq!(b.line_text_range(0, 99..200).to_string(), "");
        assert_eq!(b.line_text_range(1, 2..5).to_string(), "con");
        assert_eq!(b.line_text_range(99, 0..5).to_string(), "");

        // CJK 字节布局：a=0..1 中=1..4 文=4..7 b=7..8
        let b = Buffer::new("a中文b");
        assert_eq!(b.line_text_range(0, 1..7).to_string(), "中文");
        assert_eq!(b.line_text_range(0, 2..6).to_string(), "中文");
        assert_eq!(b.line_text_range(0, 2..3).to_string(), "中");
        assert_eq!(b.line_text_range(0, 0..2).to_string(), "a中");
        assert_eq!(b.line_text_range(0, 7..8).to_string(), "b");

        // emoji 字节布局：x=0..1 😀=1..5 y=5..6
        let b = Buffer::new("x😀y");
        assert_eq!(b.line_text_range(0, 2..4).to_string(), "😀");
        assert_eq!(b.line_text_range(0, 0..5).to_string(), "x😀");
        assert_eq!(b.line_text_range(0, 5..6).to_string(), "y");

        // CR 保留在行内容（CRLF 行内容 "a\r"）
        let b = Buffer::new("a\r\nb");
        assert_eq!(b.line_text_range(0, 0..2).to_string(), "a\r");
    }

    #[test]
    fn line_prefix_info_scans_spaces_tabs_blank_cjk() {
        let b = Buffer::new("  \tfoo\n \t \n\n中文\n\r\n");

        let info = b.line_prefix_info(0);
        assert_eq!(info.leading_ws_bytes, 3);
        assert_eq!(info.leading_ws_units, 6);
        assert_eq!(info.first_non_ws_byte, Some(3));
        assert!(!info.is_blank);

        let info = b.line_prefix_info(1);
        assert_eq!(info.leading_ws_bytes, 3);
        assert_eq!(info.leading_ws_units, 6);
        assert_eq!(info.first_non_ws_byte, None);
        assert!(info.is_blank);

        assert_eq!(
            b.line_prefix_info(2),
            LinePrefixInfo {
                leading_ws_bytes: 0,
                leading_ws_units: 0,
                first_non_ws_byte: None,
                is_blank: true,
                truncated: false,
            }
        );

        let info = b.line_prefix_info(3);
        assert_eq!(info.leading_ws_bytes, 0);
        assert_eq!(info.leading_ws_units, 0);
        assert_eq!(info.first_non_ws_byte, Some(0));
        assert!(!info.is_blank);

        // CRLF 空行（行内容 "\r"）视作空白行
        let info = b.line_prefix_info(4);
        assert!(info.is_blank);
        assert_eq!(info.first_non_ws_byte, None);

        // 尾幻影空行 / 越界行
        assert!(b.line_prefix_info(5).is_blank);
        assert!(b.line_prefix_info(99).is_blank);
    }

    /// 行首缩进只计 ASCII 空格/Tab（旧 `leading_indent` 口径），空白判定走
    /// `char::is_whitespace`（`trim_start` 口径）：U+3000/NBSP 不计入缩进字节/单位，
    /// 但参与 blank/first_non_ws 判定；内嵌 `\r` 不计缩进、判空白；CRLF 空行 blank。
    #[test]
    fn line_prefix_info_matches_leading_indent_unicode_cr_semantics() {
        let b = Buffer::new("  \u{3000}x\n\u{00A0}  y\n  \rz\n\r\n  \t  \n");
        // 0: "  \u{3000}x" → 行首仅 2 空格计缩进；U+3000 是空白但不计缩进；
        // 首个非空白是 'x'（字节偏移 2 + 3 = 5）。
        let info = b.line_prefix_info(0);
        assert_eq!(info.leading_ws_bytes, 2);
        assert_eq!(info.leading_ws_units, 2);
        assert_eq!(info.first_non_ws_byte, Some(5));
        assert!(!info.is_blank);
        assert!(!info.truncated);

        // 1: "\u{00A0}  y" → 首字符 NBSP 非空格/Tab → 缩进 0；首个非空白 'y' 偏移 2+2=4。
        let info = b.line_prefix_info(1);
        assert_eq!(info.leading_ws_bytes, 0);
        assert_eq!(info.leading_ws_units, 0);
        assert_eq!(info.first_non_ws_byte, Some(4));
        assert!(!info.is_blank);

        // 2: "  \rz" → 缩进只计 2 空格（\r 截断缩进）；\r 属空白，首个非空白 'z' 偏移 3。
        let info = b.line_prefix_info(2);
        assert_eq!(info.leading_ws_bytes, 2);
        assert_eq!(info.leading_ws_units, 2);
        assert_eq!(info.first_non_ws_byte, Some(3));
        assert!(!info.is_blank);

        // 3: CRLF 空行内容 "\r" → blank，缩进 0。
        let info = b.line_prefix_info(3);
        assert!(info.is_blank);
        assert_eq!(info.first_non_ws_byte, None);
        assert_eq!(info.leading_ws_bytes, 0);
        assert_eq!(info.leading_ws_units, 0);

        // 4: "  \t  " → 全空格/Tab：bytes=5、units=2+4+2=8，blank。
        let info = b.line_prefix_info(4);
        assert!(info.is_blank);
        assert_eq!(info.leading_ws_bytes, 5);
        assert_eq!(info.leading_ws_units, 8);
    }

    /// Extreme 纯空白行（>100k）前缀扫描有界：只扫到前缀上限，确定性降级并标记
    /// truncated；Long 行（≤16384B）保持精确全扫（全空白仍为 blank）。
    #[test]
    fn extreme_whitespace_line_prefix_scan_is_bounded() {
        let huge = " ".repeat(100_000);
        let b = Buffer::new(&huge);
        let info = b.line_prefix_info(0);
        assert!(info.truncated, "Extreme 纯空白行前缀扫描应标记截断");
        assert!(info.is_blank, "已扫描段全空白 → 确定性降级为 blank");
        assert_eq!(info.first_non_ws_byte, None);
        assert_eq!(info.leading_ws_bytes, LINE_PREFIX_SCAN_CAP_BYTES);
        assert_eq!(info.leading_ws_units, LINE_PREFIX_SCAN_CAP_BYTES);
        assert!(
            info.leading_ws_bytes <= LINE_PREFIX_SCAN_CAP_BYTES,
            "扫描量必须被上限封顶"
        );

        // Long 行（=16384B 不算 Extreme）仍精确全扫，不截断。
        let long = " ".repeat(crate::line_stats::EXTREME_LINE_MIN_BYTES);
        let lb = Buffer::new(&long);
        let li = lb.line_prefix_info(0);
        assert!(!li.truncated);
        assert!(li.is_blank);
        assert_eq!(li.leading_ws_bytes, crate::line_stats::EXTREME_LINE_MIN_BYTES);

        // Extreme 行在前缀上限内出现非空白 → 精确返回、不截断。
        let mut text = " ".repeat(10);
        text.push('x');
        text.push_str(&" ".repeat(20_000));
        let eb = Buffer::new(&text);
        let ei = eb.line_prefix_info(0);
        assert!(!ei.truncated);
        assert!(!ei.is_blank);
        assert_eq!(ei.leading_ws_bytes, 10);
        assert_eq!(ei.first_non_ws_byte, Some(10));
    }

    fn collect_stamps(b: &Buffer) -> Vec<LineStamp> {
        (0..b.line_count()).map(|r| b.line_stamp(r)).collect()
    }

    /// 校验 replace_region 类编辑后的行戳 splice 规则：
    /// prefix `< old_a` 原戳保持；suffix `> old_b` 行号平移 `delta` 后原戳保持；
    /// 受影响新行 `[old_a, new_b]` 全部为全新代际（且不等同任何旧戳）。
    fn assert_replace_region_invariants(
        before: &Buffer,
        after: &Buffer,
        old_a: usize,
        old_b: usize,
        inserted_at: usize,
        new_len: usize,
    ) {
        let old_stamps = collect_stamps(before);
        let new_stamps = collect_stamps(after);
        let delta = after.line_count() as isize - before.line_count() as isize;
        for r in 0..old_a {
            assert_eq!(
                new_stamps[r], old_stamps[r],
                "prefix row {r} 的行戳必须保留"
            );
        }
        for old_r in (old_b + 1)..before.line_count() {
            let new_r = (old_r as isize + delta) as usize;
            assert!(new_r < after.line_count());
            assert_eq!(
                new_stamps[new_r], old_stamps[old_r],
                "suffix 旧行 {old_r} → 新行 {new_r} 的行戳必须保留"
            );
        }
        let new_b = after.line_of_offset((inserted_at + new_len).min(after.len()));
        assert!(new_b >= old_a);
        let max_old_gen = old_stamps
            .iter()
            .map(|s| s.generation)
            .max()
            .unwrap_or(0);
        for r in old_a..=new_b {
            assert!(
                new_stamps[r].generation > max_old_gen,
                "受影响行 {r} 应分配新代际: {:?} vs old max {max_old_gen}",
                new_stamps[r]
            );
            for s in &old_stamps {
                assert_ne!(
                    new_stamps[r], *s,
                    "受影响行 {r} 不得复用任何旧行戳: {:?}",
                    new_stamps[r]
                );
            }
        }
    }

    #[test]
    fn line_stamps_initial_shape_stats_and_out_of_range() {
        let mut b = Buffer::new("a\nb\nc");
        assert_eq!(b.line_count(), 3);
        let stamps = collect_stamps(&b);
        assert_ne!(stamps[0].generation, 0);
        assert!(stamps.iter().all(|s| s.generation == stamps[0].generation));
        assert!(stamps.windows(2).all(|w| w[1].ordinal == w[0].ordinal + 1));
        assert_eq!(b.line_key(0).doc_id, b.id());
        assert_eq!(b.line_key(2).stamp, stamps[2]);

        let version = b.version();
        let shape = DocumentShape::estimate_for_parts(3, 5);
        b.apply_shape(shape.clone());
        b.apply_stats_with_shape(5, LineWidthHistogram::new(), shape);
        assert_eq!(b.version(), version, "apply_shape/apply_stats 不推进版本");
        assert_eq!(collect_stamps(&b), stamps, "统计更新不改行戳");

        // 越界行返回确定性空戳（generation=0），绝不与真实行戳撞键。
        let oob = b.line_stamp(99);
        assert_eq!(oob.generation, 0);
        assert_eq!(oob, b.line_stamp(99));
        assert!(stamps.iter().all(|s| *s != oob));

        // 默认空缓冲：1 行（空行），有有效代际；新换 Buffer id 必不同。
        let d = Buffer::default();
        assert_eq!(d.line_count(), 1);
        assert_ne!(d.line_stamp(0).generation, 0);
        let d2 = Buffer::default();
        assert_ne!(d.id(), d2.id());
        assert_ne!(d.line_key(0), d2.line_key(0), "不同文档行键必不同");
        let _ = version;
    }

    #[test]
    fn line_stamps_edit_insert_delete_above_and_below() {
        let mut b = Buffer::new("L0\nL1\nL2\nL3\nL4");
        let s0 = collect_stamps(&b);
        assert_eq!(s0.len(), 5);

        // 编辑中间行 L2（同行替换）：prefix/suffix 戳保留，仅行 2 新代际。
        let before = b.clone();
        let e = b.apply_edit(b.line_start(2)..b.line_end(2), "XX");
        assert_eq!(b.line_text(2), "XX");
        assert_replace_region_invariants(&before, &b, 2, 2, e.start, e.new_text.len());
        let s1 = collect_stamps(&b);
        assert_eq!(s1[0], s0[0]);
        assert_eq!(s1[1], s0[1]);
        assert_ne!(s1[2], s0[2]);
        assert_eq!(s1[3], s0[3]);
        assert_eq!(s1[4], s0[4]);

        // undo / redo 走 replace_region：仅受影响行新代际，其它行保持当前戳。
        let before_undo = b.clone();
        b.undo_edit(&e);
        assert_eq!(b.line_text(2), "L2");
        assert_replace_region_invariants(
            &before_undo,
            &b,
            2,
            2,
            e.start,
            e.old_text.len(),
        );
        let s2 = collect_stamps(&b);
        assert_eq!(s2[0], s1[0]);
        assert_eq!(s2[1], s1[1]);
        assert_ne!(s2[2], s1[2]);
        assert_eq!(s2[3], s1[3]);
        assert_eq!(s2[4], s1[4]);

        let before_redo = b.clone();
        b.redo_edit(&e);
        assert_eq!(b.line_text(2), "XX");
        assert_replace_region_invariants(
            &before_redo,
            &b,
            2,
            2,
            e.start,
            e.new_text.len(),
        );
        let s3 = collect_stamps(&b);
        assert_eq!(s3[0], s2[0]);
        assert_eq!(s3[1], s2[1]);
        assert_ne!(s3[2], s2[2]);
        assert_eq!(s3[3], s2[3]);
        assert_eq!(s3[4], s2[4]);

        // 行 1 尾插入新行：旧行 0 保留；旧行 2..4 行号 +1 戳保留；行 1/2 新代际。
        let before = b.clone();
        let pos = b.line_end(1);
        assert_eq!(before.line_of_offset(pos), 1);
        let e2 = b.apply_edit(pos..pos, "\nNEW");
        assert_eq!(b.line_count(), 6);
        assert_eq!(b.line_text(1), "L1");
        assert_eq!(b.line_text(2), "NEW");
        assert_eq!(b.line_text(3), "XX");
        assert_replace_region_invariants(&before, &b, 1, 1, e2.start, e2.new_text.len());
        let s_before = collect_stamps(&before);
        let s_after = collect_stamps(&b);
        assert_eq!(s_after[0], s_before[0]);
        for old_r in 2..5 {
            assert_eq!(s_after[old_r + 1], s_before[old_r]);
        }
        assert_ne!(s_after[1], s_before[1]);
        assert_ne!(s_after[2], s_before[1]);

        // 删除刚插入的 NEW 行（范围跨行）：prefix 保留；suffix 平移 -1 保留；
        // 受影响边界行（旧行 2..=3）新代际。
        let before = b.clone();
        let del_start = b.line_start(2);
        let del_end = b.line_start(3);
        let old_a = before.line_of_offset(del_start);
        let old_b = before.line_of_offset(del_end);
        assert_eq!(old_a, 2);
        assert_eq!(old_b, 3);
        let e3 = b.apply_edit(del_start..del_end, "");
        assert_eq!(b.line_count(), 5);
        assert_eq!(b.line_text(2), "XX");
        assert_replace_region_invariants(
            &before,
            &b,
            old_a,
            old_b,
            e3.start,
            e3.new_text.len(),
        );
        let s_before_del = collect_stamps(&before);
        let s_after_del = collect_stamps(&b);
        for r in 0..old_a {
            assert_eq!(s_after_del[r], s_before_del[r]);
        }
        for old_r in (old_b + 1)..before.line_count() {
            assert_eq!(s_after_del[old_r - 1], s_before_del[old_r]);
        }
    }

    #[test]
    fn line_stamps_multiline_replace_preserves_prefix_and_shifted_suffix() {
        let mut b = Buffer::new("A\nB\nC\nD\nE\nF");
        let range = b.line_start(1)..b.line_start(4);
        let old_a = b.line_of_offset(range.start);
        let old_b = b.line_of_offset(range.end);
        let before = b.clone();
        let old_stamps = collect_stamps(&before);
        let e = b.apply_edit(range, "X\nY\nZ\nW\n");
        assert_replace_region_invariants(
            &before,
            &b,
            old_a,
            old_b,
            e.start,
            e.new_text.len(),
        );
        assert_eq!(b.line_text(0), "A");
        assert_eq!(b.line_text(1), "X");
        assert_eq!(b.line_text(4), "W");
        // 尾部旧行 F 平移后戳逐位保留。
        let delta = b.line_count() as isize - before.line_count() as isize;
        let new_f = (5isize + delta) as usize;
        assert_eq!(b.line_text(new_f), "F");
        assert_eq!(b.line_stamp(new_f), old_stamps[5]);
    }

    #[test]
    fn line_stamps_append_chunk_partial_and_full_line() {
        let mut b = Buffer::new("A\nB");
        let s0 = collect_stamps(&b);

        // 部分行追加："A\nB" + "C" → "A\nBC"：行 0 保留，旧末行 1 新代际。
        b.append_chunk("C", 0, LineWidthHistogram::new());
        assert_eq!(b.to_string(), "A\nBC");
        assert_eq!(b.line_count(), 2);
        let s1 = collect_stamps(&b);
        assert_eq!(s1[0], s0[0]);
        assert!(s1[1].generation > s0[1].generation);
        assert_ne!(s1[1], s0[1]);

        // 整行追加："A\nBC" + "\nD" → "A\nBC\nD"：行 0 保留；旧末行 1 + 新行 2 新代际。
        b.append_chunk("\nD", 0, LineWidthHistogram::new());
        assert_eq!(b.to_string(), "A\nBC\nD");
        assert_eq!(b.line_count(), 3);
        let s2 = collect_stamps(&b);
        assert_eq!(s2[0], s0[0]);
        assert!(s2[1].generation > s1[0].generation);
        assert_eq!(s2[1].generation, s2[2].generation);
        assert_ne!(s2[1], s1[1]);
        assert_ne!(s2[2], s0[0]);

        // 空块：不改行数/行戳。
        let s_before_empty = collect_stamps(&b);
        b.append_chunk("", 0, LineWidthHistogram::new());
        assert_eq!(collect_stamps(&b), s_before_empty);

        // 旧末行是尾幻影空行："head\n" + "tail\n" → "head\ntail\n"：
        // 行 0 保留；旧幻影行（行 1）+ 新末行（行 2）新代际。
        let mut p = Buffer::new("head\n");
        assert_eq!(p.line_count(), 2);
        let p0 = collect_stamps(&p);
        p.append_chunk("tail\n", 0, LineWidthHistogram::new());
        assert_eq!(p.to_string(), "head\ntail\n");
        assert_eq!(p.line_count(), 3);
        let p1 = collect_stamps(&p);
        assert_eq!(p1[0], p0[0]);
        assert!(p1[1].generation > p0[1].generation);
        assert_eq!(p1[1].generation, p1[2].generation);
        assert_ne!(p1[1], p0[1]);
        assert_ne!(p1[2], p0[1]);

        // 空文档追加："" → "abc"：原唯一空行被续写 → 新代际。
        let mut e = Buffer::new("");
        let e0 = collect_stamps(&e);
        e.append_chunk("abc", 0, LineWidthHistogram::new());
        assert_eq!(e.to_string(), "abc");
        assert_eq!(e.line_count(), 1);
        assert_ne!(e.line_stamp(0), e0[0]);
        assert!(e.line_stamp(0).generation > e0[0].generation);
    }

    #[test]
    fn line_stamps_replace_text_keep_id_preserves_prefix_only() {
        let mut b = Buffer::new("a\nb\nc\nd");
        assert_eq!(b.line_count(), 4);
        let old = collect_stamps(&b);
        let id = b.id();
        let version = b.version();

        // tail_append_row=3（旧末行 d 可能被续写）：保留 < min(3, 3) = 3 行（0,1,2）；
        // 行 3 起全部新代际。
        let rope = Rope::from("a\nb\nc\nd\nmore\nlines");
        let (mx, hist) = compute_line_stats(&rope);
        b.replace_text_keep_id(rope, mx, hist, 3);
        assert_eq!(b.id(), id);
        assert_eq!(b.version(), version + 1);
        assert_eq!(b.line_count(), 6);
        let new = collect_stamps(&b);
        for r in 0..3 {
            assert_eq!(new[r], old[r], "前缀行 {r} 应保留戳");
        }
        let max_old = old.iter().map(|s| s.generation).max().unwrap();
        for r in 3..6 {
            assert!(new[r].generation > max_old, "行 {r} 应新代际");
        }
        assert_eq!(new[3].generation, new[5].generation);

        // tail_append_row=0：全部行新代际。
        let mut b0 = Buffer::new("a\nb\nc");
        let old0 = collect_stamps(&b0);
        let rope0 = Rope::from("a\nb\nc\nd");
        let (mx0, hist0) = compute_line_stats(&rope0);
        b0.replace_text_keep_id(rope0, mx0, hist0, 0);
        let new0 = collect_stamps(&b0);
        assert_eq!(new0.len(), 4);
        let max_old0 = old0.iter().map(|s| s.generation).max().unwrap();
        assert!(new0.iter().all(|s| s.generation > max_old0));

        // tail_append_row 很大：保留 < min(大, old_count-1)=2 → 行 0,1 保留。
        let mut bl = Buffer::new("a\nb\nc");
        let oldl = collect_stamps(&bl);
        let ropel = Rope::from("a\nb\nc\nd\ne");
        let (mxl, histl) = compute_line_stats(&ropel);
        bl.replace_text_keep_id(ropel, mxl, histl, 99);
        let newl = collect_stamps(&bl);
        assert_eq!(newl[0], oldl[0]);
        assert_eq!(newl[1], oldl[1]);
        assert_ne!(newl[2], oldl[2]);
        assert!(newl[2].generation > oldl[0].generation);

        // 新行数短于保留前缀：仅保留新行数范围内的前缀，余行移除不 panic。
        let mut bs = Buffer::new("a\nb\nc\nd");
        let olds = collect_stamps(&bs);
        let ropes = Rope::from("a\nb");
        let (mxs, hists) = compute_line_stats(&ropes);
        bs.replace_text_keep_id(ropes, mxs, hists, 99);
        assert_eq!(bs.line_count(), 2);
        assert_eq!(bs.line_stamp(0), olds[0]);
        assert_eq!(bs.line_stamp(1), olds[1]);
    }

    #[test]
    fn line_stamps_whole_tree_swap_invalidates_all_rows() {
        let mut b = Buffer::new("a\nb\nc");
        let old = collect_stamps(&b);
        let id = b.id();
        // replace_text_full 即使内容逐位相同也保守换新代际（无编辑元数据）。
        let _ = b.replace_text_full(Rope::from("a\nb\nc"), 0);
        assert_eq!(b.id(), id, "整树换装保持文档 id");
        let new = collect_stamps(&b);
        assert_eq!(new.len(), 3);
        let max_old = old.iter().map(|s| s.generation).max().unwrap();
        for r in 0..3 {
            assert!(new[r].generation > max_old);
            assert_ne!(new[r], old[r]);
        }
        // restore_rope_snapshot 同样整树换新代际。
        let old2 = new;
        b.restore_rope_snapshot(Rope::from("x\ny"));
        let new2 = collect_stamps(&b);
        assert_eq!(new2.len(), 2);
        let max_old2 = old2.iter().map(|s| s.generation).max().unwrap();
        assert!(new2.iter().all(|s| s.generation > max_old2));
    }

    #[test]
    fn line_stamps_randomized_edit_sequence_preserves_only_unaffected_rows() {
        let mut b = Buffer::new("L00\nL01\nL02\nL03\nL04\nL05\nL06\nL07\nL08\nL09");
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        let inserts = [
            "", "x", "yz", "\n", "a\nb", "a\nb\nc", "\nNEW", "NN", "L", "\n\n", "  ",
            "q\n\nr",
        ];
        for step in 0..80 {
            let len = b.len();
            let old_lines: Vec<String> = (0..b.line_count())
                .map(|r| b.line_text(r).to_string())
                .collect();
            let r1 = next();
            let r2 = next();
            let start = if len == 0 {
                0
            } else {
                (r1 as usize) % (len + 1)
            };
            let end = if len == 0 {
                0
            } else {
                start + ((r2 as usize) % (len - start + 1))
            };
            let old_a = b.line_of_offset(start);
            let old_b = b.line_of_offset(end);
            let old_before = b.clone();
            let ins = inserts[(next() as usize) % inserts.len()];
            let edit = b.apply_edit(start..end, ins);
            assert_replace_region_invariants(
                &old_before,
                &b,
                old_a,
                old_b,
                edit.start,
                edit.new_text.len(),
            );
            let delta = b.line_count() as isize - old_lines.len() as isize;
            let new_lines: Vec<String> = (0..b.line_count())
                .map(|r| b.line_text(r).to_string())
                .collect();
            // 内容逐字节对比：保留 prefix/suffix 行内容与戳均不变；受影响新行即使内容
            // 巧合等于旧行，也因新代际不得复用旧戳（由 invariant 助手逐旧戳比对）。
            for r in 0..old_a {
                assert_eq!(new_lines[r], old_lines[r], "step {step} prefix row {r} 内容");
                assert_eq!(b.line_stamp(r), old_before.line_stamp(r));
            }
            for old_r in (old_b + 1)..old_lines.len() {
                let new_r = (old_r as isize + delta) as usize;
                assert_eq!(
                    new_lines[new_r], old_lines[old_r],
                    "step {step} suffix old row {old_r} → new row {new_r} 内容"
                );
                assert_eq!(b.line_stamp(new_r), old_before.line_stamp(old_r));
            }
            let new_b = b.line_of_offset((edit.start + edit.new_text.len()).min(b.len()));
            let max_old_gen = collect_stamps(&old_before)
                .iter()
                .map(|s| s.generation)
                .max()
                .unwrap_or(0);
            for r in old_a..=new_b {
                assert!(b.line_stamp(r).generation > max_old_gen);
                for old_r in 0..old_lines.len() {
                    if new_lines[r] == old_lines[old_r] {
                        assert_ne!(
                            b.line_stamp(r),
                            old_before.line_stamp(old_r),
                            "step {step} 受影响行 {r} 内容虽与旧行 {old_r} 相同，戳必须为新代际"
                        );
                    }
                }
            }
            // 穿插 undo/redo，验证反向/重放同样只失效受影响行。
            if step % 7 == 3 {
                let before_undo = b.clone();
                let undo_a = b.line_of_offset(edit.inserted_range().start);
                let undo_b = b.line_of_offset(edit.inserted_range().end);
                b.undo_edit(&edit);
                assert_replace_region_invariants(
                    &before_undo,
                    &b,
                    undo_a,
                    undo_b,
                    edit.start,
                    edit.old_text.len(),
                );
                let restored: Vec<String> = (0..b.line_count())
                    .map(|r| b.line_text(r).to_string())
                    .collect();
                assert_eq!(restored, old_lines, "step {step} undo 内容应还原");

                let before_redo = b.clone();
                let redo_a = b.line_of_offset(edit.replaced_range().start);
                let redo_b = b.line_of_offset(edit.replaced_range().end);
                b.redo_edit(&edit);
                assert_replace_region_invariants(
                    &before_redo,
                    &b,
                    redo_a,
                    redo_b,
                    edit.replaced_range().start,
                    edit.new_text.len(),
                );
                let redone: Vec<String> = (0..b.line_count())
                    .map(|r| b.line_text(r).to_string())
                    .collect();
                assert_eq!(redone, new_lines, "step {step} redo 内容应重放");
            }
        }
    }

    /// `offset_for_char_column` 的 O(log) ropey 换算与旧逐字符累加语义逐位一致：
    /// 覆盖多字节字符边界/字符内部列/列越界夹行尾/行号越界夹末行/空缓冲/CRLF 行。
    #[test]
    fn offset_for_char_column_matches_char_walk_semantics() {
        fn reference(b: &Buffer, line: usize, column: usize) -> usize {
            let line = line.min(b.line_count().saturating_sub(1));
            let ls = b.line_start(line);
            let le = b.line_end(line);
            let mut bytes = 0usize;
            for (n, ch) in b.text.slice(ls..le).chars().enumerate() {
                if n >= column {
                    break;
                }
                bytes += ch.len_utf8();
            }
            ls + bytes
        }
        let texts = [
            "",
            "a\nb",
            "ab中文\n\nxyz\r\nlast",
            "中文\r\n尾行\n",
            "😀e\u{301}x\n\t短",
        ];
        for text in texts {
            let b = Buffer::new(text);
            let lines = b.line_count();
            for line in 0..lines + 2 {
                for column in 0..12 {
                    assert_eq!(
                        b.offset_for_char_column(line, column),
                        reference(&b, line, column),
                        "text={text:?} line={line} column={column}"
                    );
                }
            }
            // 巨大越界列：夹到末行行尾，不 panic。
            let huge = b.offset_for_char_column(usize::MAX, usize::MAX);
            assert_eq!(huge, reference(&b, usize::MAX, usize::MAX), "巨大越界列");
        }
        // 空文档/越界行：行首 0。
        let e = Buffer::default();
        assert_eq!(e.offset_for_char_column(0, 0), 0);
        assert_eq!(e.offset_for_char_column(0, 99), 0);
        assert_eq!(e.offset_for_char_column(99, 99), 0);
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
