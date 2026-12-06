//! 光标移动：纯函数，输入 `&Buffer` + 字节偏移 → 新字节偏移（或 + 首选列）。
//!
//! 设计吸收 zed `navigation`/`movement`：上下移动不依赖文本内容，而是把目标换算成
//! 「目标列」（这里为字符列，见 [`crate::editor::selection::Selection::preferred_column`]），
//! 抗等宽/混排与行长度差异。

use crate::editor::buffer::Buffer;
use ropey::Rope;
use std::ops::Range;

/// 上一个字符的起始字节（已在偏移处或越界则不变）。
pub fn char_left(rope: &Rope, offset: usize) -> usize {
    let mut at = offset.min(rope.len());
    if at == 0 {
        return 0;
    }
    loop {
        at -= 1;
        if at == 0 || rope.is_char_boundary(at) {
            break;
        }
    }
    at
}

/// 下一个字符的起始字节（已在末尾则不变）。
pub fn char_right(rope: &Rope, offset: usize) -> usize {
    let at = offset.min(rope.len());
    if at >= rope.len() {
        return rope.len();
    }
    let ch = rope.slice(at..).chars().next();
    at + ch.map_or(0, |c| c.len_utf8())
}

/// 当前偏移左侧紧邻字符。
pub fn prev_char(rope: &Rope, offset: usize) -> Option<char> {
    let start = char_left(rope, offset);
    if start >= offset {
        return None;
    }
    rope.slice(start..offset).chars().next()
}

/// 当前偏移处字符。
pub fn next_char(rope: &Rope, offset: usize) -> Option<char> {
    if offset >= rope.len() {
        return None;
    }
    rope.slice(offset..).chars().next()
}

/// 词字符判定：字母/数字/下划线（**编辑器既有词导航/双击选词共用定义**；
/// find whole-word 边界校验复用同一定义，勿另造分隔符集）。
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 移动到前一个词的词首（跳过左侧空白）。
pub fn word_left(rope: &Rope, offset: usize) -> usize {
    let mut pos = char_left(rope, offset);
    while let Some(c) = prev_char(rope, pos) {
        if c.is_whitespace() {
            pos = char_left(rope, pos);
        } else {
            break;
        }
    }
    while let Some(c) = prev_char(rope, pos) {
        if is_word_char(c) {
            pos = char_left(rope, pos);
        } else {
            break;
        }
    }
    pos
}

/// 移动到下一个词的词尾（跳过右侧空白）。
pub fn word_right(rope: &Rope, offset: usize) -> usize {
    let mut pos = offset.min(rope.len());
    while let Some(c) = next_char(rope, pos) {
        if c.is_whitespace() {
            pos = char_right(rope, pos);
        } else {
            break;
        }
    }
    while let Some(c) = next_char(rope, pos) {
        if is_word_char(c) {
            pos = char_right(rope, pos);
        } else {
            break;
        }
    }
    pos
}

/// 行首（字符列 0）。
pub fn to_line_start(buffer: &Buffer, offset: usize) -> usize {
    buffer.line_start(buffer.line_of_offset(offset))
}

/// 行尾（不含换行符）。
pub fn to_line_end(buffer: &Buffer, offset: usize) -> usize {
    buffer.line_end(buffer.line_of_offset(offset))
}

/// 整篇起点。
pub fn to_doc_start(_buffer: &Buffer) -> usize {
    0
}

/// 整篇终点。
pub fn to_doc_end(buffer: &Buffer) -> usize {
    buffer.len()
}

/// 向 `row_delta` 方向移动光标。`preferred_column` 为已有目标列；`None` 时以当前
/// 字符列作为目标列并回传（首次上下移动的记忆）。返回 `(新偏移, 目标列)`。
pub fn move_vertical(
    buffer: &Buffer,
    offset: usize,
    row_delta: isize,
    preferred_column: Option<u32>,
) -> (usize, u32) {
    let row = buffer.line_of_offset(offset);
    let total = buffer.line_count();
    if total == 0 {
        return (0, 0);
    }
    let target_row = (row as isize + row_delta).clamp(0, total as isize - 1) as usize;
    let col = preferred_column.unwrap_or_else(|| buffer.char_column(offset) as u32);
    let new_offset = buffer.offset_for_char_column(target_row, col as usize);
    (new_offset, col)
}

/// A1 WordWrap（C7/D3b）：目标段内按「目标字符列」落字节——cheap MVP：字符列
/// **clamp 段尾**（跨段后目标段较短则落到段尾，不越界）。语义：
/// - `row` = 逻辑行；`seg` = 该行内**目标段**字节区间（`seg.start/end` 为行内偏移）；
/// - `col` = 目标字符列（相对**段首**；由调用方用「像素锚/段内列」双轨给出）；
/// - 返回 `(绝对字节, 落列（相对段首，clamp 后）)`——落列回传内存，后续步保持目标。
pub fn wrapped_segment_target(
    buffer: &Buffer,
    row: usize,
    seg: &Range<usize>,
    col: u32,
) -> (usize, u32) {
    let line = buffer.line_text(row);
    let seg_end = seg.end.min(line.len());
    let seg_start = seg.start.min(seg_end);
    let seg_text = &line[seg_start..seg_end];
    let seg_chars = seg_text.chars().count() as u32;
    let col = col.min(seg_chars);
    // 段首之前的行内字符数 → 目标绝对字符下标（行内）→ 字节（`offset_for_char_column`
    // 恒落在字符边界上，不会劈开 CJK/emoji）。
    let base_chars = line[..seg_start].chars().count() as u32;
    let off = buffer.offset_for_char_column(row, (base_chars + col) as usize);
    (off, col)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::buffer::Buffer;

    #[test]
    fn wrapped_segment_target_clamps_to_segment_end() {
        let b = Buffer::new("abcdefghijklmnopqrstuvwxyz");
        // 段 0 = [0,10)；段 1 = [10,26)。目标列相对**段首**。
        let seg0 = 0..10usize;
        let seg1 = 10..26usize;
        // 列落在段内 → 该列。
        let (off, col) = wrapped_segment_target(&b, 0, &seg0, 4);
        assert_eq!((off, col), (4, 4), "段内列 → 同列字节");
        // 列超段 → clamp 段尾。
        let (off, col) = wrapped_segment_target(&b, 0, &seg0, 20);
        assert_eq!((off, col), (10, 10), "段 0 短 → clamp 段尾（字节 10）");
        // 段 1 列 3 → 绝对字节 13。
        let (off, col) = wrapped_segment_target(&b, 0, &seg1, 3);
        assert_eq!((off, col), (13, 3), "段 1 列 3 → 绝对字节 13");
    }

    #[test]
    fn wrapped_segment_target_char_boundary_cjk() {
        // 4 个 3 字节 CJK = [0,12)。
        let b = Buffer::new("中文测试aaa");
        let seg = 0..12usize;
        let (off, col) = wrapped_segment_target(&b, 0, &seg, 2);
        assert_eq!((off, col), (6, 2), "第 2 个 CJK → 字节 6（字符边界）");
        // clamp 段尾 4 字符 → 字节 12。
        let (off, col) = wrapped_segment_target(&b, 0, &seg, 99);
        assert_eq!((off, col), (12, 4), "clamp 到段尾字符边界（12）");
    }

    #[test]
    fn wrapped_segment_target_segment_start_offset_beyond_line() {
        // 目标段区间越界（调用方防呆）→ clamp 到行内可切片范围。
        let b = Buffer::new("short");
        // 段 [start, end) 越出行长：start 已夹到 len。
        let seg = 5..99usize;
        let (off, col) = wrapped_segment_target(&b, 0, &seg, 0);
        // seg.start=5=len → 空段文本 → seg_chars=0 → col 0 → base_chars = 5 字符.
        assert_eq!((off, col), (5, 0), "越界段 start 夹到行尾、col clamp 0");
    }
}
