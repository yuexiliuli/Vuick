//! 长行策略与文档形状统计（Phase 0/1 基础层，纯数据/纯函数）。
//!
//! 产品策略（集中在本模块，禁止消费方散写阈值）：
//! - Normal：行内容字节数 ≤ [`LONG_LINE_MIN_BYTES`]（4096 B）；
//! - Long：> 4096 B 且 ≤ [`EXTREME_LINE_MIN_BYTES`]（16384 B）；
//! - Extreme：> 16384 B。
//!
//! 能力映射（由 [`LinePolicy`] 集中判定）：
//! - 仅 Normal 允许整行一次性 shape（Long 起走窗口化路径）；
//! - Normal/Long 允许进入 syntect 解析；Extreme 为纯文本 opaque（状态屏障后续接入）；
//! - 仅 Extreme 走「单行横向」wrap（不参与普通软折行）。
//!
//! 行口径与 `rope_ext`/`buffer` 一致：仅 `\n` 断行、行内容含 `\r` 不含 `\n`、
//! 尾换行产生幻影空行、空文档 1 行空串。

use std::collections::BTreeMap;

use ropey::Rope;

use crate::buffer::char_width_units;
use crate::rope_ext::{ChunkCursor, RopeExt};

/// Normal 行上限（字节，含 `\r`、不含 `\n`）：行内容字节数等于 4096 仍属 Normal。
pub const LONG_LINE_MIN_BYTES: usize = 4096;
/// Extreme 行起点（字节）：行字节数 > 16384 才属 Extreme，等于 16384 仍属 Long。
pub const EXTREME_LINE_MIN_BYTES: usize = 16384;
/// 行首前缀扫描（`Buffer::line_prefix_info` / fold `LinePrefixScan`）对 Extreme 行的
/// 字节上限（16 KiB）：Normal/Long 行（≤ [`EXTREME_LINE_MIN_BYTES`]）仍精确全扫；
/// Extreme 行最多读此字节数，防止每帧对 16MB+ 纯空白行做整行扫描。扫描到上限仍全为
/// 空白时返回确定性降级结果（`truncated = true`、按已扫范围输出空白语义），不再读余下字节。
pub const LINE_PREFIX_SCAN_CAP_BYTES: usize = 16 * 1024;

/// 行分级（按行内容字节数判定）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LineClass {
    #[default]
    Normal,
    Long,
    Extreme,
}

/// 长行阈值与能力判定的集中入口（全部 `const fn`，纯函数、无状态）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LinePolicy;

impl LinePolicy {
    /// Normal 行上限（字节）：≤ 该值为 Normal。
    pub const LONG_LINE_MIN_BYTES: usize = LONG_LINE_MIN_BYTES;
    /// Extreme 行起点（字节）：> 该值为 Extreme。
    pub const EXTREME_LINE_MIN_BYTES: usize = EXTREME_LINE_MIN_BYTES;

    /// 按行内容字节数分级：≤4096 Normal，4097..=16384 Long，>16384 Extreme。
    pub const fn class_of(bytes: usize) -> LineClass {
        if bytes > EXTREME_LINE_MIN_BYTES {
            LineClass::Extreme
        } else if bytes > LONG_LINE_MIN_BYTES {
            LineClass::Long
        } else {
            LineClass::Normal
        }
    }

    /// 是否为长行（Long 或 Extreme，即字节数 > [`LONG_LINE_MIN_BYTES`]）。
    pub const fn is_long(bytes: usize) -> bool {
        bytes > LONG_LINE_MIN_BYTES
    }

    /// 是否为超长行（Extreme，即字节数 > [`EXTREME_LINE_MIN_BYTES`]）。
    pub const fn is_extreme(bytes: usize) -> bool {
        bytes > EXTREME_LINE_MIN_BYTES
    }

    /// 是否允许整行一次性 shape：仅 Normal 允许；Long/Extreme 走窗口化路径。
    pub const fn allow_full_line_shaping(class: LineClass) -> bool {
        matches!(class, LineClass::Normal)
    }

    /// 是否允许进入 syntect 解析：Extreme 为纯文本 opaque（状态屏障后续接入）。
    pub const fn can_parse_syntect(class: LineClass) -> bool {
        !matches!(class, LineClass::Extreme)
    }

    /// 是否使用「单行横向」wrap：仅 Extreme 使用（不参与普通软折行）。
    pub const fn wrap_single_row(class: LineClass) -> bool {
        matches!(class, LineClass::Extreme)
    }
}

/// 单行度量（行内容口径：含 `\r`、不含 `\n`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineMetrics {
    pub bytes: usize,
    pub chars: usize,
    pub units: usize,
    pub class: LineClass,
}

impl LineMetrics {
    /// 从行内容文本构造（调用方保证 `line` 不含尾部 `\n`；若含则按原样计入）。
    pub fn from_str(line: &str) -> Self {
        let bytes = line.len();
        let mut chars = 0usize;
        let mut units = 0usize;
        for ch in line.chars() {
            chars += 1;
            units += char_width_units(ch);
        }
        Self {
            bytes,
            chars,
            units,
            class: LinePolicy::class_of(bytes),
        }
    }

    /// 从 Rope 的指定逻辑行构造（越界行按空行处理，不分配整行 `String`）。
    pub fn from_rope_line(rope: &Rope, row: usize) -> Self {
        if row >= rope.lines_len() {
            return Self::from_str("");
        }
        let line = rope.slice_line(row);
        let bytes = line.len();
        let mut chars = 0usize;
        let mut units = 0usize;
        for ch in line.chars() {
            chars += 1;
            units += char_width_units(ch);
        }
        Self {
            bytes,
            chars,
            units,
            class: LinePolicy::class_of(bytes),
        }
    }

    /// 拼接测量（单位数/字节/字符数可加；class 按合并后的字节数重算）。
    /// 用于 append 把旧末行与新块首行合并时的零扫描增量更新。
    pub fn concat(self, tail: LineMetrics) -> LineMetrics {
        let bytes = self.bytes.saturating_add(tail.bytes);
        Self {
            bytes,
            chars: self.chars.saturating_add(tail.chars),
            units: self.units.saturating_add(tail.units),
            class: LinePolicy::class_of(bytes),
        }
    }
}

/// 三类行的计数表（纯数据，支持增量 add/remove）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineClassCounts {
    pub normal: usize,
    pub long: usize,
    pub extreme: usize,
}

impl LineClassCounts {
    pub const fn new() -> Self {
        Self {
            normal: 0,
            long: 0,
            extreme: 0,
        }
    }

    pub fn add(&mut self, class: LineClass) {
        match class {
            LineClass::Normal => self.normal += 1,
            LineClass::Long => self.long += 1,
            LineClass::Extreme => self.extreme += 1,
        }
    }

    /// 移除一行计数（饱和减法：计数已为 0 时不 panic、不下溢）。
    pub fn remove(&mut self, class: LineClass) {
        let slot = match class {
            LineClass::Normal => &mut self.normal,
            LineClass::Long => &mut self.long,
            LineClass::Extreme => &mut self.extreme,
        };
        *slot = slot.saturating_sub(1);
    }

    pub const fn get(&self, class: LineClass) -> usize {
        match class {
            LineClass::Normal => self.normal,
            LineClass::Long => self.long,
            LineClass::Extreme => self.extreme,
        }
    }

    pub const fn total(&self) -> usize {
        self.normal + self.long + self.extreme
    }
}

/// 文档形状：行数、最长行字节/字符数、各类行计数。
///
/// 可增量维护（[`Self::record_line`]/[`Self::remove_line`]/[`Self::record_metrics`]/
/// [`Self::remove_metrics`]）：内部保留行字节长度与字符长度的频次表，使删除最长行后
/// [`Self::max_line_bytes`]/[`Self::max_line_chars`] 也能精确回落。纯数据、`Send`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentShape {
    line_count: usize,
    max_line_bytes: usize,
    max_line_chars: usize,
    class_counts: LineClassCounts,
    /// 行字节长度频次（用于删除后精确回落 max_line_bytes）。
    byte_freq: BTreeMap<usize, usize>,
    /// 行字符数频次（用于删除后精确回落 max_line_chars）。
    char_freq: BTreeMap<usize, usize>,
    /// 是否为 [`Self::estimate_for_parts`] 生成的 O(1) 近似形状。
    ///
    /// **编辑漂移说明**：估计形状的频次表是合成分布（假定仅 1 条最长行、其余全空），
    /// 之后经 [`Self::record_metrics`]/[`Self::remove_metrics`] 做增量编辑维护时，
    /// 移除真实旧行度量可能与合成频次/分类不一致 → 形状保持近似且可能继续漂移
    /// （`line_count` 精确，但 `max_line_*`/类计数仅为估计）。该标记在增量更新后
    /// 仍保持 `true`，供调用方/后台 heal 识别（[`Self::is_estimated`]），并用精确
    /// 统计经 `Buffer::apply_shape`/`apply_stats_with_shape` 替换真值；打开路径不为此
    /// 引入同步全扫。
    estimated: bool,
}

impl Default for DocumentShape {
    fn default() -> Self {
        Self::empty()
    }
}

impl DocumentShape {
    /// 零行累加器（注意：这不是「空文档」的精确形状——Rope 空文档按行口径含 1 个空行；
    /// 该构造用于 record/remove 增量累加起点）。
    pub fn empty() -> Self {
        Self {
            line_count: 0,
            max_line_bytes: 0,
            max_line_chars: 0,
            class_counts: LineClassCounts::new(),
            byte_freq: BTreeMap::new(),
            char_freq: BTreeMap::new(),
            estimated: false,
        }
    }

    /// 精确流式全扫：语义与 [`RopeExt::lines_len`] 一致（LF 断行、CR 保留在行内容、
    /// 尾换行幻影空行、空文档 1 行空串）；bytes 不含 `\n`、含 `\r`。
    pub fn from_rope(rope: &Rope) -> Self {
        let mut shape = Self::empty();
        for (_, _, line) in ChunkCursor::new(rope, 0, 0) {
            shape.record_metrics(LineMetrics::from_str(line.as_str()));
        }
        shape
    }

    /// 从字符串精确构造（行口径与 [`Self::from_rope`] 一致：`""` = 1 空行，
    /// `"a\n"` = 2 行 ["a", ""]）。
    pub fn from_str(s: &str) -> Self {
        let mut shape = Self::empty();
        for_each_str_line(s, |line| shape.record_line(line));
        shape
    }

    /// O(1) 近似构造（用于超大文档的 `from_parts`/`replace_text_keep_id` 等快路径）：
    /// 已知行数与最长行字符数，但未知逐行字节分布——按 ASCII「1 字符 = 1 字节」
    /// 估算 `max_line_bytes = max_line_chars`，假定仅 1 行为该最长行、其余行计 Normal
    /// 且长度 0。结果**仅近似**（`is_estimated() == true`），后续应由精确实测形状经
    /// `Buffer::apply_shape`/`apply_stats_with_shape` 替换。
    ///
    /// 注意：若在 heal 之前发生增量编辑，`record_metrics`/`remove_metrics` 会在合成
    /// 频次上增删真实行度量 → 形状继续漂移且 `estimated` 标记保持 `true`（见字段说明）。
    pub fn estimate_for_parts(line_count: usize, max_line_chars: usize) -> Self {
        if line_count == 0 {
            return Self::empty();
        }
        let est_max_bytes = max_line_chars;
        let max_class = LinePolicy::class_of(est_max_bytes);
        let remaining = line_count - 1;

        let mut class_counts = LineClassCounts::new();
        class_counts.add(max_class);
        class_counts.normal += remaining;

        let mut byte_freq = BTreeMap::new();
        let mut char_freq = BTreeMap::new();
        *byte_freq.entry(est_max_bytes).or_insert(0) += 1;
        *char_freq.entry(max_line_chars).or_insert(0) += 1;
        if remaining > 0 {
            *byte_freq.entry(0).or_insert(0) += remaining;
            *char_freq.entry(0).or_insert(0) += remaining;
        }
        Self {
            line_count,
            max_line_bytes: est_max_bytes,
            max_line_chars,
            class_counts,
            byte_freq,
            char_freq,
            estimated: true,
        }
    }

    /// 是否为 O(1) 近似形状（[`Self::estimate_for_parts`] 生成且尚未被精确形状替换）。
    pub fn is_estimated(&self) -> bool {
        self.estimated
    }

    /// 记录一行（按行内容文本测量）。
    pub fn record_line(&mut self, line: &str) {
        self.record_metrics(LineMetrics::from_str(line));
    }

    /// 移除一行（按行内容文本测量）。
    pub fn remove_line(&mut self, line: &str) {
        self.remove_metrics(LineMetrics::from_str(line));
    }

    /// 按已测度量记录一行。
    pub fn record_metrics(&mut self, m: LineMetrics) {
        self.line_count += 1;
        self.max_line_bytes = self.max_line_bytes.max(m.bytes);
        self.max_line_chars = self.max_line_chars.max(m.chars);
        self.class_counts.add(m.class);
        *self.byte_freq.entry(m.bytes).or_insert(0) += 1;
        *self.char_freq.entry(m.chars).or_insert(0) += 1;
    }

    /// 按已测度量移除一行（删除最长行时从频次表精确回落最大值）。
    pub fn remove_metrics(&mut self, m: LineMetrics) {
        if self.line_count == 0 {
            return;
        }
        self.line_count -= 1;
        self.class_counts.remove(m.class);
        freq_remove(&mut self.byte_freq, m.bytes);
        freq_remove(&mut self.char_freq, m.chars);
        self.max_line_bytes = self.byte_freq.keys().next_back().copied().unwrap_or(0);
        self.max_line_chars = self.char_freq.keys().next_back().copied().unwrap_or(0);
    }

    pub fn line_count(&self) -> usize {
        self.line_count
    }

    pub fn max_line_bytes(&self) -> usize {
        self.max_line_bytes
    }

    pub fn max_line_chars(&self) -> usize {
        self.max_line_chars
    }

    pub fn class_count(&self, class: LineClass) -> usize {
        self.class_counts.get(class)
    }

    pub fn class_counts(&self) -> LineClassCounts {
        self.class_counts
    }

    /// 是否存在长行（Long 或 Extreme）。
    pub fn has_long_lines(&self) -> bool {
        self.class_counts.long > 0 || self.class_counts.extreme > 0
    }

    /// 是否存在超长行（Extreme）。
    pub fn has_extreme_lines(&self) -> bool {
        self.class_counts.extreme > 0
    }
}

/// 行首信息（`Buffer::line_prefix_info` 返回）。
///
/// 口径分离（与旧 `leading_indent`/`str::trim_start` 双向对齐）：
/// - `leading_ws_*`：只统计行首连续 **ASCII 空格/Tab**（`' '`、`'\t'`，与旧
///   `leading_indent` 一致；U+3000 表意空格、NBSP、`'\r'` 等不计）；
/// - `is_blank`/`first_non_ws_byte`：按 `char::is_whitespace`（与 `trim_start` 一致；
///   `'\r'` 计入空白，CRLF 空行内容 `"\r"` 为 blank）。
/// - Extreme 行（> [`EXTREME_LINE_MIN_BYTES`] 字节）最多扫描
///   [`LINE_PREFIX_SCAN_CAP_BYTES`] 字节；到上限仍全为空白时返回确定性降级结果
///   （`truncated = true`、`is_blank = true`、`first_non_ws_byte = None`，`leading_ws_*`
///   仅计到上限），不继续扫描余下字节。Normal/Long 行始终精确全扫（`truncated = false`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinePrefixInfo {
    /// 行首连续 ASCII 空格/Tab（`' '`/`'\t'`）的字节数（与旧 `leading_indent` 一致）。
    pub leading_ws_bytes: usize,
    /// 行首连续 ASCII 空格/Tab 的宽度单位数（空格=1、Tab=4；与旧 `leading_indent` 一致）。
    pub leading_ws_units: usize,
    /// 首个非空白字符（`char::is_whitespace` 口径）的字节偏移；整行空白/空串为 `None`。
    pub first_non_ws_byte: Option<usize>,
    /// 是否整行空白（`char::is_whitespace` 口径；空串/纯空白含 `\r` 均 `true`）。
    pub is_blank: bool,
    /// Extreme 行前缀扫描是否在上限处截断（Normal/Long 恒 `false`）。
    pub truncated: bool,
}

/// 频次表移除：计数归零即删键。
fn freq_remove(map: &mut BTreeMap<usize, usize>, key: usize) {
    if let Some(c) = map.get_mut(&key) {
        *c -= 1;
        if *c == 0 {
            map.remove(&key);
        }
    }
}

/// 按 Rope 行口径遍历字符串的每一行（LF 断行、`\r` 保留在行内容、尾换行产生幻影
/// 空行、空串产出 1 个空行）。按字节找 `\n`（ASCII 不会出现在 UTF-8 续字节中，安全）。
pub(crate) fn for_each_str_line(s: &str, mut f: impl FnMut(&str)) {
    if s.is_empty() {
        f("");
        return;
    }
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for i in 0..bytes.len() {
        if bytes[i] == b'\n' {
            f(&s[start..i]);
            start = i + 1;
        }
    }
    // s 以 '\n' 结尾时 start == len → 产出幻影空行；否则产出最后一行。
    f(&s[start..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape_reference(rope: &Rope) -> (usize, usize, usize, LineClassCounts) {
        let mut counts = LineClassCounts::new();
        let mut max_bytes = 0usize;
        let mut max_chars = 0usize;
        let mut line_count = 0usize;
        for i in 0..rope.lines_len() {
            let line = rope.slice_line(i);
            let bytes = line.len();
            let chars = line.chars().count();
            line_count += 1;
            max_bytes = max_bytes.max(bytes);
            max_chars = max_chars.max(chars);
            counts.add(LinePolicy::class_of(bytes));
        }
        (line_count, max_bytes, max_chars, counts)
    }

    #[test]
    fn policy_boundaries_are_centralized() {
        assert_eq!(LinePolicy::class_of(0), LineClass::Normal);
        assert_eq!(LinePolicy::class_of(4096), LineClass::Normal);
        assert_eq!(LinePolicy::class_of(4097), LineClass::Long);
        assert_eq!(LinePolicy::class_of(16384), LineClass::Long);
        assert_eq!(LinePolicy::class_of(16385), LineClass::Extreme);

        assert!(!LinePolicy::is_long(4096));
        assert!(LinePolicy::is_long(4097));
        assert!(LinePolicy::is_long(16385));
        assert!(!LinePolicy::is_extreme(16384));
        assert!(LinePolicy::is_extreme(16385));

        assert!(LinePolicy::allow_full_line_shaping(LineClass::Normal));
        assert!(!LinePolicy::allow_full_line_shaping(LineClass::Long));
        assert!(!LinePolicy::allow_full_line_shaping(LineClass::Extreme));

        assert!(LinePolicy::can_parse_syntect(LineClass::Normal));
        assert!(LinePolicy::can_parse_syntect(LineClass::Long));
        assert!(!LinePolicy::can_parse_syntect(LineClass::Extreme));

        assert!(!LinePolicy::wrap_single_row(LineClass::Normal));
        assert!(!LinePolicy::wrap_single_row(LineClass::Long));
        assert!(LinePolicy::wrap_single_row(LineClass::Extreme));
    }

    #[test]
    fn line_metrics_counts_bytes_chars_units() {
        let m = LineMetrics::from_str("a\t中\r");
        assert_eq!(m.bytes, 1 + 1 + 3 + 1);
        assert_eq!(m.chars, 4);
        assert_eq!(m.units, 1 + 4 + 2 + 1);
        assert_eq!(m.class, LineClass::Normal);

        let rope = Rope::from("ab\n中文\r\n");
        assert_eq!(
            LineMetrics::from_rope_line(&rope, 0),
            LineMetrics::from_str("ab")
        );
        assert_eq!(
            LineMetrics::from_rope_line(&rope, 1),
            LineMetrics::from_str("中文\r")
        );
        // 尾幻影空行
        assert_eq!(
            LineMetrics::from_rope_line(&rope, 2),
            LineMetrics::from_str("")
        );
        // 越界行按空行处理
        assert_eq!(
            LineMetrics::from_rope_line(&rope, 99),
            LineMetrics::from_str("")
        );

        let joined = LineMetrics::from_str("ab").concat(LineMetrics::from_str("中"));
        assert_eq!(joined.bytes, 5);
        assert_eq!(joined.chars, 3);
        assert_eq!(joined.units, 4);
    }

    #[test]
    fn shape_from_rope_matches_reference_and_from_str() {
        let long = "长".repeat(3000); // 跨 rope 叶 → ChunkCursor Owned 路径
        let cases: Vec<String> = [
            "",
            "a",
            "a\n",
            "a\nb",
            "\n\n",
            "中文\r\n尾行\n",
            "hello\tworld\nsecond",
            "consistent\r\ncrlf\r\n",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([format!("{long}\n尾行"), long.clone()])
        .collect();
        for text in &cases {
            let rope = Rope::from_str(text.as_str());
            let shape = DocumentShape::from_rope(&rope);
            let (lc, mb, mc, counts) = shape_reference(&rope);
            assert_eq!(shape.line_count(), lc, "line_count: {text:.60}");
            assert_eq!(shape.max_line_bytes(), mb, "max_line_bytes: {text:.60}");
            assert_eq!(shape.max_line_chars(), mc, "max_line_chars: {text:.60}");
            assert_eq!(shape.class_counts(), counts, "class_counts: {text:.60}");

            let from_str = DocumentShape::from_str(text);
            assert_eq!(shape, from_str, "from_rope == from_str: {text:.60}");
        }
    }

    #[test]
    fn shape_record_remove_tracks_max_exactly() {
        let mut shape = DocumentShape::empty();
        assert_eq!(shape.line_count(), 0);
        assert_eq!(shape.max_line_bytes(), 0);
        assert_eq!(shape.max_line_chars(), 0);
        assert!(!shape.has_long_lines());
        assert!(!shape.has_extreme_lines());

        shape.record_line("abc");
        shape.record_line("de");
        assert_eq!(shape.line_count(), 2);
        assert_eq!(shape.max_line_bytes(), 3);
        assert_eq!(shape.max_line_chars(), 3);
        assert_eq!(shape.class_count(LineClass::Normal), 2);

        shape.remove_line("abc");
        assert_eq!(shape.line_count(), 1);
        assert_eq!(shape.max_line_bytes(), 2, "删最长行后最大值回落");
        assert_eq!(shape.max_line_chars(), 2);

        shape.record_line("x");
        shape.remove_line("de");
        shape.remove_line("x");
        assert_eq!(shape.line_count(), 0);
        assert_eq!(shape.max_line_bytes(), 0);
        assert_eq!(shape.class_counts(), LineClassCounts::new());
    }

    #[test]
    fn shape_estimate_for_parts_is_consistent() {
        let shape = DocumentShape::estimate_for_parts(5, 5000);
        assert_eq!(shape.line_count(), 5);
        assert_eq!(shape.max_line_bytes(), 5000);
        assert_eq!(shape.max_line_chars(), 5000);
        assert_eq!(shape.class_count(LineClass::Long), 1);
        assert_eq!(shape.class_count(LineClass::Normal), 4);
        assert_eq!(shape.class_count(LineClass::Extreme), 0);
        assert!(shape.has_long_lines());
        assert!(!shape.has_extreme_lines());

        let extreme = DocumentShape::estimate_for_parts(1, 20000);
        assert_eq!(extreme.class_count(LineClass::Extreme), 1);
        assert!(extreme.has_extreme_lines());

        let empty = DocumentShape::estimate_for_parts(0, 0);
        assert_eq!(empty.line_count(), 0);

        let all_blank = DocumentShape::estimate_for_parts(3, 0);
        assert_eq!(all_blank.line_count(), 3);
        assert_eq!(all_blank.max_line_bytes(), 0);
        assert_eq!(all_blank.class_count(LineClass::Normal), 3);
    }

    #[test]
    fn for_each_str_line_matches_rope_line_semantics() {
        for text in ["", "a", "a\n", "a\nb", "\n", "\n\n", "a\r\n"] {
            let mut got = Vec::new();
            for_each_str_line(text, |line| got.push(line.to_string()));
            let rope = Rope::from(text);
            let expected: Vec<String> = (0..rope.lines_len())
                .map(|i| rope.slice_line(i).to_string())
                .collect();
            assert_eq!(got, expected, "text={text:?}");
        }
    }
}
