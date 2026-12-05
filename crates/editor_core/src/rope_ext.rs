//! `ropey::Rope` 的本地扩展（收编自 gpui-component `input::RopeExt` 的应用用法子集）。
//!
//! `gpui_component::input::Rope` 就是对 `ropey::Rope` 的 re-export（同一版本依赖）。
//! 本模块把本项目用到的几个便利方法（行切片 / 行号↔字节 / 区间替换 / 字节↔点）就地
//! 移植，替换 `gpui_component::input::RopeExt`，行为与原文**逐字节一致**（含越界、
//! CRLF、字符边界语义），为彻底移除 gpui-component 依赖清障（见 `docs/ui-migration.md`
//! #1）。未用到的 RopeExt 方法（word 查询、UTF-16 换算等）暂不移植。

use std::ops::Range;

use gpui::SharedString;
use ropey::{LineType, Rope, RopeSlice};

/// 行内位置：`row` 行号 + `column` **字节**列（0 基，对齐原 gpui-component `Point`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Point {
    pub row: usize,
    pub column: usize,
}

impl Point {
    pub fn new(row: usize, column: usize) -> Self {
        Self { row, column }
    }
}

/// 字符边界裁剪方向（对齐原 `sum_tree::Bias` 的 Left/Right 语义，仅这两档所需）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bias {
    Left,
    Right,
}

/// 逐行迭代器：每行 slice 含 `\r`、不含 `\n`（对齐原 `RopeLines`）。
pub struct RopeLines<'a> {
    rope: &'a Rope,
    row: usize,
    end_row: usize,
}

impl<'a> RopeLines<'a> {
    pub fn new(rope: &'a Rope) -> Self {
        let end_row = rope.lines_len();
        Self {
            row: 0,
            end_row,
            rope,
        }
    }
}

impl<'a> Iterator for RopeLines<'a> {
    type Item = RopeSlice<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.row >= self.end_row {
            return None;
        }
        let line = self.rope.slice_line(self.row);
        self.row += 1;
        Some(line)
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.row = self.row.saturating_add(n);
        self.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.end_row - self.row;
        (len, Some(len))
    }
}

impl ExactSizeIterator for RopeLines<'_> {}
impl std::iter::FusedIterator for RopeLines<'_> {}

/// `ropey::Rope` 便捷方法（收编自 gpui-component `input::RopeExt` 的应用用法子集）。
pub trait RopeExt {
    /// 行首字节偏移（0 基）。
    fn line_start_offset(&self, row: usize) -> usize;
    /// 行尾字节偏移（含 `\n`）；行越界时返回 rope 末尾。
    fn line_end_offset(&self, row: usize) -> usize;
    /// 行切片（含 `\r`、不含 `\n`）；行越界返回空切片。
    fn slice_line(&self, row: usize) -> RopeSlice<'_>;
    /// 逐行迭代（每个 slice 含 `\r`、不含 `\n`）。
    fn iter_lines(&self) -> RopeLines<'_>;
    /// 行数（LF 计行）。
    fn lines_len(&self) -> usize;
    /// 行的字节长度（含 `\r`、不含 `\n`）；越界返回 0。
    fn line_len(&self, row: usize) -> usize;
    /// 把字节区间替换为新文本（区间端点裁到字符边界）。
    fn replace(&mut self, range: Range<usize>, new_text: &str);
    /// 字节偏移 → (行, 字节列)。
    fn offset_to_point(&self, offset: usize) -> Point;
    /// (行, 字节列) → 字节偏移（行越界返回 rope 末尾）。
    fn point_to_offset(&self, point: Point) -> usize;
    /// 把偏移裁到字符边界（`Left` 向前取整 / `Right` 向后取整）。
    fn clip_offset(&self, offset: usize, bias: Bias) -> usize;
}

impl RopeExt for Rope {
    fn slice_line(&self, row: usize) -> RopeSlice<'_> {
        let total_lines = self.lines_len();
        if row >= total_lines {
            return self.slice(0..0);
        }

        let line = self.line(row, LineType::LF);
        if line.len() > 0 {
            let line_end = line.len() - 1;
            if line.is_char_boundary(line_end) && line.char(line_end) == '\n' {
                return line.slice(..line_end);
            }
        }

        line
    }

    fn iter_lines(&self) -> RopeLines<'_> {
        RopeLines::new(self)
    }

    fn line_len(&self, row: usize) -> usize {
        self.slice_line(row).len()
    }

    /// 行首字节偏移（0 基）。直接 `line_to_byte_idx` 单次树下降（改前经
    /// `point_to_offset(Point(row, 0))` 会顺带算 `line_len`（又一次 `slice_line` 下降）——
    /// 大档逐行 `line_start_offset` 时多出整倍的树下降成本）。行为与旧实现逐字节一致
    /// （越界返回 rope 末尾）。
    fn line_start_offset(&self, row: usize) -> usize {
        if row >= self.lines_len() {
            return self.len();
        }
        self.line_to_byte_idx(row, LineType::LF)
    }

    fn offset_to_point(&self, offset: usize) -> Point {
        let offset = self.clip_offset(offset, Bias::Left);
        let row = self.byte_to_line_idx(offset, LineType::LF);
        let line_start = self.line_to_byte_idx(row, LineType::LF);
        let column = offset.saturating_sub(line_start);
        Point::new(row, column)
    }

    fn point_to_offset(&self, point: Point) -> usize {
        if point.row >= self.lines_len() {
            return self.len();
        }

        let line_start = self.line_to_byte_idx(point.row, LineType::LF);
        // 行尾偏移 = 行首 + 行内容长度（`slice_line` 含 `\r`、不含 `\n`），与
        // `line_end_offset` 同口径；但不得调用 `line_end_offset`（它经 `line_start_offset`
        // 回指本函数 → 递归）。列超行尾夹到行尾（与 `offset_to_point` 逆映射口径一致），
        // 行首加列用 saturating 防 `usize::MAX` 列 debug 溢出 panic。
        let line_end = line_start + self.line_len(point.row);
        line_start.saturating_add(point.column).min(line_end)
    }

    fn line_end_offset(&self, row: usize) -> usize {
        if row > self.lines_len() {
            return self.len();
        }

        self.line_start_offset(row) + self.line_len(row)
    }

    fn lines_len(&self) -> usize {
        self.len_lines(LineType::LF)
    }

    fn replace(&mut self, range: Range<usize>, new_text: &str) {
        let range =
            self.clip_offset(range.start, Bias::Left)..self.clip_offset(range.end, Bias::Right);
        self.remove(range.clone());
        self.insert(range.start, new_text);
    }

    fn clip_offset(&self, offset: usize, bias: Bias) -> usize {
        if offset > self.len() {
            return self.len();
        }

        if self.is_char_boundary(offset) {
            return offset;
        }

        if bias == Bias::Left {
            self.floor_char_boundary(offset)
        } else {
            self.ceil_char_boundary(offset)
        }
    }
}

/// 单字节查找：debug = 内联 word-at-a-time；release = memchr SIMD（不劣化）。
/// P2 随共享骨架从 find.rs 提升至此（rope 行级扫描的通用字节基元，find 亦复用）。
#[inline(always)]
pub(crate) fn mem_find_byte(hay: &[u8], b: u8) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_byte(hay, b)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memchr(b, hay)
    }
}

/// debug 专用：word-at-a-time（u64 SWAR）字节扫描原语。全部 `#[inline(always)]`
/// 强制内联（debug 也内联），把「找下一候选」融进扫描循环，免 memchr 每候选调用的
/// 未优化分派开销。release 不编译本模块（走 memchr SIMD）。
#[cfg(debug_assertions)]
mod debug_core {
    /// u64 SWAR 判零：8 字节块中是否含某个目标字节。
    #[inline(always)]
    fn has_zero(w: u64) -> bool {
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        (w.wrapping_sub(LO) & !w & HI) != 0
    }

    /// word-at-a-time 单字节查找（内联进调用方循环）。
    #[inline(always)]
    pub(super) fn find_byte(hay: &[u8], b: u8) -> Option<usize> {
        let splat = (b as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            // SAFETY: i+8 <= len，[i..i+8) 均在界内；x86 未对齐读原生支持。
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if has_zero(w ^ splat) {
                while i < len {
                    if hay[i] == b {
                        return Some(i);
                    }
                    i += 1;
                }
            } else {
                i += 8;
            }
        }
        while i < len {
            if hay[i] == b {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// word-at-a-time 双字节查找（ByteFold 首字节两大小写变体定位）。
    #[inline(always)]
    pub(super) fn find_byte2(hay: &[u8], a: u8, c: u8) -> Option<usize> {
        let splat_a = (a as u64).wrapping_mul(0x0101_0101_0101_0101);
        let splat_c = (c as u64).wrapping_mul(0x0101_0101_0101_0101);
        let len = hay.len();
        let p = hay.as_ptr();
        let mut i = 0usize;
        while i + 8 <= len {
            // SAFETY: 同 find_byte。
            let w = unsafe { std::ptr::read_unaligned(p.add(i) as *const u64) };
            if has_zero(w ^ splat_a) || has_zero(w ^ splat_c) {
                while i < len {
                    let b = hay[i];
                    if b == a || b == c {
                        return Some(i);
                    }
                    i += 1;
                }
            } else {
                i += 8;
            }
        }
        while i < len {
            let b = hay[i];
            if b == a || b == c {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// word-at-a-time 子串精确查找：首字节候选 + 逐字节比对（比 memmem 少了每次
    /// 构造 Two-Way searcher 的未优化调用开销）。
    #[inline(always)]
    pub(super) fn find_needle(hay: &[u8], needle: &[u8]) -> Option<usize> {
        debug_assert!(!needle.is_empty(), "空 needle 不会进原子串查找");
        let first = needle[0];
        let n = needle.len();
        if n == 1 {
            return find_byte(hay, first);
        }
        let len = hay.len();
        if len < n {
            return None;
        }
        let mut from = 0usize;
        // 候选搜索只到 `len - n`（留足 needle 尾空间）。
        while from + n <= len {
            let r = find_byte(&hay[from..len - n + 1], first)?;
            let s = from + r;
            if &hay[s..s + n] == needle {
                return Some(s);
            }
            from = s + 1;
        }
        None
    }
}

/// 双字节查找：debug = 内联 word-at-a-time；release = memchr2 SIMD（不劣化）。
/// P2 随共享骨架从 find.rs 提升至此（通用字节基元，ByteFold 首字节变体定位）。
#[inline(always)]
pub(crate) fn mem_find_byte2(hay: &[u8], a: u8, c: u8) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_byte2(hay, a, c)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memchr2(a, c, hay)
    }
}

/// 子串精确查找：debug = 首字节候选 + 逐字节比对（内联核）；release = memmem Two-Way。
/// P2 随共享骨架从 find.rs 提升至此（通用字节基元）。
#[inline(always)]
pub(crate) fn mem_find_needle(hay: &[u8], needle: &[u8]) -> Option<usize> {
    #[cfg(debug_assertions)]
    {
        debug_core::find_needle(hay, needle)
    }
    #[cfg(not(debug_assertions))]
    {
        memchr::memmem::find(hay, needle)
    }
}

// ---------------------------------------------------------------------------
// 共享骨架：顺序 chunk 游标 + 按行迭代（P2，自 find.rs 提升至此——rope 行级原语的正
// 确归属，供 find 逐行 / fold 全扫 / 行宽统计共用）。把「打开大文档仍逐行
// `slice_line`/`line` B-tree 下降」的同类税（fold/括号扫描、`compute_line_stats` 全量）
// 一并消除。单块行 `Borrowed` 零拷贝借用（`&'r str` 借自 rope 既有 chunk）、跨块行
// `Owned` 拼接（`line_buf` 循环外复用单次分配）。行为与 find 的 `scan_rope_regex`
// 行装配主路径逐字节同源（同 chunk 迭代拼行姿势），行段语义与 ropey
// `lines_len`/`slice_line` 一致：仅 `\n` 断行、`\r` 留行内容、尾换行产生
// 幻影空行、空文档 1 行空串（后三点是与 scan_rope_regex「消费语义」的有意差异——
// 前者按 ropey 行口径，后者按 find 命中口径）。
// ---------------------------------------------------------------------------

/// 行文本：单块行借自 rope 既有 chunk（零拷贝，`'r` = 对 `&Rope` 的借期，可在游标
/// 推进后继续持有）；跨块行由 [`ChunkCursor`] 拼接成自持 `String`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineText<'r> {
    /// 完全落在一块内的行（借自 `&'r str` chunk，零拷贝）。
    Borrowed(&'r str),
    /// 跨块行的拼接结果（自持 `String`）。
    Owned(String),
}

impl<'r> LineText<'r> {
    /// 统一文本视图（行文本消费入口）。
    pub fn as_str(&self) -> &str {
        match self {
            LineText::Borrowed(s) => s,
            LineText::Owned(s) => s,
        }
    }
}

/// 字节级顺序 chunk 游标：从 `start_byte` 起按需拉 `rope.chunks_at` 块流，按行产出
/// `(row, line_start_byte, LineText)`。`start_byte` 通常行对齐（整篇扫描 0/0）；非行首
/// 起点时首行 = `[start_byte, 首个 \n)`（自洽、可用于分块续扫），`start_row` 为对应行号。
pub struct ChunkCursor<'r> {
    iter: ropey::iter::Chunks<'r>,
    /// 当前块全局起始字节（下一块的首字节绝对偏移）。
    cs: usize,
    cur: Option<&'r str>,
    /// 下一 `\n` 搜索起点（绝对字节）。
    seek: usize,
    /// 跨块行装配缓冲（循环外复用；单块行不占用）。
    line_buf: Vec<u8>,
    /// 当前行号（`start_row` 起、逐 `\n` 递增）。
    row: usize,
    /// 当前行首全局字节偏移。
    line_start_abs: usize,
    /// 已产出完（含收尾段）标记，防无限重发。
    finished: bool,
}

impl<'r> ChunkCursor<'r> {
    /// `start_byte`：起始全局字节偏移（**须为字符边界**；行对齐语义：`[start_byte, 首个 \n)`
    /// 作为首行；`start_byte == rope.len()`（文档尾）按「尾中点」看待：产出
    /// `[start_byte, len)` 段（通常为空串；非严格 ropey 幻影行——无尾换行档该段在任何
    /// ropey 行都不存在，仅对分块续扫语义自洽。产线消费者均从 `(0,0)` 构造，此边界无害）。
    /// `start_row`：该偏移对应的行号。
    pub fn new(rope: &'r Rope, start_byte: usize, start_row: usize) -> Self {
        let start = start_byte.min(rope.len());
        let (mut iter, first_start) = rope.chunks_at(start);
        let cur = iter.next();
        Self {
            iter,
            cs: first_start,
            cur,
            seek: start,
            line_buf: Vec::new(),
            row: start_row,
            line_start_abs: start,
            finished: false,
        }
    }

    /// 推进到下一块（`cs` 更新为下一块首字节绝对偏移）。
    fn advance_chunk(&mut self) {
        let ce = self.cs + self.cur.map_or(0, |c| c.len());
        self.cs = ce;
        self.cur = self.iter.next();
    }

    /// 产出下一行 `(row, line_start_byte, LineText)`；已扫完 → `None`。
    /// 行段语义 = ropey `lines_len`/`slice_line`：仅 `\n` 断行、`\r` 留行内容、
    /// 尾 `\n` 产生幻影空行、空文档 1 行（空串）。末行无尾 `\n` 且落单块内 → Borrowed。
    pub fn next_line(&mut self) -> Option<(usize, usize, LineText<'r>)> {
        if self.finished {
            return None;
        }
        let out_row = self.row;
        let out_start = self.line_start_abs;
        loop {
            let Some(chunk) = self.cur else {
                // 空文档（迭代器自始为空）：1 行空串；或尾 `\n` 后的幻影空行。
                self.finished = true;
                return Some((
                    out_row,
                    out_start,
                    LineText::Owned(
                        String::from_utf8(std::mem::take(&mut self.line_buf))
                            .expect("rope 为合法 UTF-8"),
                    ),
                ));
            };
            let ce = self.cs + chunk.len();
            let bytes = chunk.as_bytes();
            if self.seek >= ce {
                self.advance_chunk();
                continue;
            }
            let rel = self.seek - self.cs;
            if let Some(r) = mem_find_byte(&bytes[rel..], b'\n') {
                let ln_abs = self.cs + rel + r;
                let text = if self.line_buf.is_empty() && self.line_start_abs >= self.cs {
                    LineText::Borrowed(&chunk[self.line_start_abs - self.cs..rel + r])
                } else {
                    self.line_buf.extend_from_slice(&bytes[rel..rel + r]);
                    LineText::Owned(
                        String::from_utf8(std::mem::take(&mut self.line_buf))
                            .expect("rope 为合法 UTF-8"),
                    )
                };
                self.row += 1;
                self.seek = ln_abs + 1;
                self.line_start_abs = ln_abs + 1;
                return Some((out_row, out_start, text));
            } else {
                // 本块余段无 `\n`：可能是跨块行续接，也可能是文档末行（无尾 `\n`）。
                // 先探下一块再决定：下一块存在 → 并入缓冲续接；不存在 → 末行按
                // 「借最后一块零拷贝（单块行）/ 拼接（跨块行）」就地收口，避免末行
                // 白白多一次缓冲拼接分配。
                let next = self.iter.next();
                if let Some(next_str) = next {
                    self.line_buf.extend_from_slice(&bytes[rel..]);
                    self.seek = ce;
                    self.cs = ce;
                    self.cur = Some(next_str);
                    continue;
                }
                self.cs = ce;
                self.cur = None;
                self.finished = true;
                if self.line_buf.is_empty() {
                    return Some((out_row, out_start, LineText::Borrowed(&chunk[rel..])));
                }
                self.line_buf.extend_from_slice(&bytes[rel..]);
                return Some((
                    out_row,
                    out_start,
                    LineText::Owned(
                        String::from_utf8(std::mem::take(&mut self.line_buf))
                            .expect("rope 为合法 UTF-8"),
                    ),
                ));
            }
        }
    }

    /// 按行迭代的便捷入口（`ChunkCursor` 自身即迭代器；本方法显式表达意图）。
    pub fn lines(self) -> ChunkCursor<'r> {
        self
    }
}

impl<'r> Iterator for ChunkCursor<'r> {
    type Item = (usize, usize, LineText<'r>);
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.next_line()
    }
}

/// 整篇一次 chunk 扫描物化成「按行随机访问」的行文本序列（共享骨架的消费入口之
/// 一）：供既有 `Fn(usize) -> SharedString` 行访问器契约的整篇扫描消费方（fold/括号
/// 全扫）由调用方包装 `|r| SharedString::from(lines.get(r).map_or("", LineText::as_str))`
/// ——消除每次 `line_shared` 的逐行 `slice_line` B-tree 下降税（保持
/// `Fn(usize) -> SharedString` 接口不变、输出集合不变）。
///
/// 返回序列长度 = `rope.lines_len()`；越界行访问由调用侧兜底空串（与原
/// [`crate::buffer::line_shared`] 越界语义一致）。单块行零拷贝 `Borrowed`、
/// 跨块行 `Owned` 拼接，内存 ≈ 每行 24B 枚举 + 极少数跨块行自持串。
pub fn rope_line_texts(rope: &Rope) -> Vec<LineText<'_>> {
    ChunkCursor::new(rope, 0, 0).map(|(_, _, t)| t).collect()
}

/// 从 [`rope_line_texts`] 物化序列构造行访问闭包（`Fn(usize) -> SharedString + Copy`，
/// 供 fold/括号扫描等既有 `Fn(usize) -> SharedString` 契约）：越界兜底空串（语义 =
/// [`crate::buffer::line_shared`]）。配合物化序列一次性对整篇全扫服务，消除逐行
/// `slice_line` B-tree 下降税；输出集合与 line_shared 逐行一致（fold.rs 恒等测试护）。
pub fn line_texts_accessor<'a>(lines: &'a [LineText<'_>]) -> impl Fn(usize) -> SharedString + Copy + 'a {
    move |r: usize| match lines.get(r) {
        Some(lt) => SharedString::from(lt.as_str()),
        None => SharedString::new_static(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    /// 收编后行为与 gpui-component `RopeExt` 原文一致（回归护栏：含 CRLF/中文/越界）。
    #[test]
    fn ported_semantics_match_original() {
        let rope = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        assert_eq!(rope.lines_len(), 4);
        assert_eq!(rope.slice_line(0).to_string(), "Hello");
        assert_eq!(rope.slice_line(1).to_string(), "World\r");
        assert_eq!(rope.slice_line(2).to_string(), "This is a test 中文");
        assert_eq!(rope.slice_line(3).to_string(), "Rope");
        assert_eq!(rope.slice_line(6).to_string(), "", "越界返回空行");
        assert_eq!(rope.line_len(1), 6, "World\\r = 6");
        assert_eq!(rope.line_len(4), 0, "越界行长为 0");
        assert_eq!(rope.line_start_offset(1), 6);
        assert_eq!(rope.line_end_offset(0), 5);
        assert_eq!(rope.line_end_offset(3), 39);
        assert_eq!(rope.line_end_offset(10), 39, "越界返回 rope 末尾");

        let mut m = Rope::from("Hello\nWorld\r\nThis is a test 中文\nRope");
        m.replace(6..11, "Universe");
        assert_eq!(
            m.to_string(),
            "Hello\nUniverse\r\nThis is a test 中文\nRope"
        );
        let mut m = Rope::from("中文");
        m.replace(0..1, "New");
        assert_eq!(m.to_string(), "New文", "非字符边界替换应裁到边界");

        // 偏移 → 点（字节列）
        assert_eq!(
            Rope::from("a 中文🎉 test\nRope").offset_to_point("a 中".len()),
            Point::new(0, 5),
        );
        assert_eq!(
            Rope::from("a 中文🎉 test\nRope").offset_to_point("a 中文🎉 test\nR".len()),
            Point::new(1, 1),
        );

        // 边界裁剪
        let rope = Rope::from("Hello 中文🎉 test\nRope");
        assert_eq!(rope.clip_offset(7, Bias::Left), 6);
        assert_eq!(rope.clip_offset(7, Bias::Right), 9);
        assert_eq!(rope.clip_offset(100, Bias::Left), rope.len());

        // 逐行迭代
        let lines: Vec<_> = rope.iter_lines().map(|r| r.to_string()).collect();
        assert_eq!(lines, vec!["Hello 中文🎉 test", "Rope"]);
    }

    /// M 红测：`point_to_offset` 对超出行长的列不夹取、不截断——`line_start + column`
    /// 可能越到下一行/越出 rope（错位）。
    ///
    /// 期望语义：列超行尾 → 夹到行尾（offset 等价于该行 `line_end_offset`，与
    /// `offset_to_point` 逆映射口径一致），不越界。当前返回越界偏移 → 红。
    #[test]
    fn point_to_offset_clamps_column_at_line_end() {
        let rope = Rope::from("ab\nlong line here\nx");
        // 行 1 = "long line here"（14B），行首偏移 3，行尾偏移 = 3+14 = 17。
        let line_end = rope.line_end_offset(1);
        assert_eq!(line_end, 17, "行尾偏移先验（夹具演算）");
        // 超出行尾大列：应夹到行尾，不得越到下一行/越出 rope。
        let col = rope.line_len(1) + 1000;
        let got = rope.point_to_offset(Point::new(1, col));
        assert_eq!(
            got, line_end,
            "列 {} 超出行尾应夹取到行尾 {}，实测 {}",
            col, line_end, got
        );
    }

    /// M 红测（极限列）：`usize::MAX` 列当前 `line_start + column` 直接 debug 溢出 panic。
    /// 期望：不 panic 并把列夹取到行尾。
    #[test]
    fn point_to_offset_no_panic_on_max_column() {
        let rope = Rope::from("ab\nlong line here\nx");
        let line_end = rope.line_end_offset(1);
        let got = rope.point_to_offset(Point::new(1, usize::MAX));
        assert_eq!(got, line_end, "usize::MAX 列不得溢出，应夹取到行尾");
    }
}
