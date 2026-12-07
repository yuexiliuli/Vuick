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

/// `offset` 所在「词」的字节范围（含首尾）。
///
/// - 点落在**词字符**上（字母/数字/下划线/CJK 全角 `is_alphanumeric`）→ 选中所在整词。
/// - 点落在**紧贴词尾的边界**（offset 处为空白/换行/标点/EOF，但前一字符是词字符；
///   典型如双击词最后一个字的右半格把 offset 折算到词尾）→ 选中终止于此的**前一个词**
///   `[词首, offset)`（对齐 VS Code 双击手感，用户已裁定）。
/// - 其余（前导空白/行首/连空白/词前标点前无词/空行/offset==0/空文档）→ 空范围
///   （调用方按「单击光标落位」处理，不选词）。
///
/// ⚠️ 代价与取舍：offset 级无法区分「点在词尾巴右半格」与「点在紧邻词后的标点字符上」
/// ——两者都折算到同一词尾边界 offset。故双击紧贴词后的标点同样选中前一个词，这是
/// 简化后的既定行为（对齐 VS Code 手感，用户已知晓此语义）。
///
/// 与 [`word_left`]/[`word_right`] 共用 [`is_word_char`] 词字符定义（Ctrl+←→、
/// find 整词边界共用同一分隔符集，见 `find.rs` 的 `char_before/after` 判定）：
/// 词首 = 自 `offset` 向左越过连续词字符，词尾 = 自 `offset` 向右越过连续词字符。
/// **词尾与 [`word_right`] 严格一致**（word_right 从词内 offset 前进到词尾字节）；
/// 词首不直接复用 [`word_left`]——word_left 以「跳过左侧空白 + 跳过词字符」为移动
/// 语义，在 offset 恰在词首或跨空白时会退到前一个词的词首，不能作为「所在词首」。
/// 一致性由 `tests::word_range_at_*` 封闭保证（不得与 Ctrl+←→ 矛盾）。
pub fn word_range_at(rope: &Rope, offset: usize) -> Range<usize> {
    let offset = offset.min(rope.len());
    // 点不在词字符上（空白/标点/文档末尾）→ 词尾边界判定：见函数 doc 的取舍注释。
    match next_char(rope, offset) {
        Some(c) if is_word_char(c) => {}
        _ => {
            // 词尾边界：offset>0 且前一字符是词字符 → 该点落在「紧贴词尾的边界」，
            // 选中终止于 offset 的前一个词 [词首, offset)。
            if offset > 0 && prev_char(rope, offset).is_some_and(|p| is_word_char(p)) {
                let mut start = offset;
                while let Some(c) = prev_char(rope, start) {
                    if is_word_char(c) {
                        start = char_left(rope, start);
                    } else {
                        break;
                    }
                }
                return start..offset;
            }
            // 前导空白/行首/连空白/词前标点前无词/空行/offset==0 → 空范围。
            return offset..offset;
        }
    }
    // 词首：自 offset 向左越过连续词字符。
    let mut start = offset;
    while let Some(c) = prev_char(rope, start) {
        if is_word_char(c) {
            start = char_left(rope, start);
        } else {
            break;
        }
    }
    // 词尾：自 offset 向右越过连续词字符（与 word_right 同向同停）。
    let mut end = offset;
    while let Some(c) = next_char(rope, end) {
        if is_word_char(c) {
            end = char_right(rope, end);
        } else {
            break;
        }
    }
    start..end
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

    /// 词内所有「字符边界」点（含首、含末尾字符后的边界）——字节偏移由实算推导，
    /// 不手算（K143）。
    fn in_word_boundaries(word: &str) -> Vec<usize> {
        let mut v = vec![0];
        let mut p = 0;
        for ch in word.chars() {
            p += ch.len_utf8();
            if p < word.len() {
                v.push(p);
            }
        }
        v
    }

    #[test]
    fn word_range_at_selects_whole_word_from_any_inword_point() {
        // 双击语义：词内任意字符位 → 整词。覆盖 ASCII 标识符（含下划线）、CJK 连串、
        // 词间分隔（空白 / 标点）。
        let cases: &[(&str, &str)] = &[
            ("say hello_world; end", "hello_world"),
            ("abc  def  ghi", "def"),
            ("fn 数据_类型 与 下划线", "数据_类型"),
            ("// 注释 line", "注释"),
        ];
        for (text, word) in cases {
            let start = text.find(word).expect("夹具含词");
            let end = start + word.len();
            let b = Buffer::new(text);
            let rope = b.text();
            // word 内每个字符边界（相对词首）都取到整词。
            for rel in in_word_boundaries(word) {
                let off = start + rel;
                let r = word_range_at(rope, off);
                assert_eq!(r, start..end, "text={text:?} off={off} rel={rel}");
                // 与 Ctrl+→（word_right）词尾一致：word_right(off) 恒 = 词尾字节。
                assert_eq!(word_right(rope, off), end, "word_right 词尾一致 off={off}");
            }
        }
    }

    #[test]
    fn word_range_at_on_non_word_gap_is_empty() {
        // 双击真「词外」点（非词字符处且「前一字符也非词」/ offset==0 / 空文档）→ 空范围
        // （调用方按单击落位）。紧贴词尾的标点/空白会选前词（见边界用例，不再空）。
        let cases = [
            ("abc, def", 4), // 逗号后空格：prev=',' 非词
            ("abc  def", 4), // 词间第二个空格：prev=' ' 非词
            ("  abc", 1),    // 前导空白：prev=' ' 非词
            (";;;", 1),      // 纯标点串中间：prev=';' 非词
            ("，测试", 0),    // 行首标点：offset==0 → 空
            ("\nabc", 0),    // 行首换行：offset==0 → 空（前无词）
        ];
        for (text, off) in cases {
            let b = Buffer::new(text);
            let r = word_range_at(b.text(), off);
            assert_eq!(r, off..off, "text={text:?} off={off} 应空范围");
        }
        // 空文档 / 空行（无字符可前）→ 空范围。
        for text in ["", "\n\n"] {
            let b = Buffer::new(text);
            assert_eq!(word_range_at(b.text(), 0), 0..0, "text={text:?}");
        }
    }

    #[test]
    fn word_range_at_word_end_boundary_selects_preceding_word() {
        // 词尾边界（VS Code 对齐）：双击词末字右半格 → offset 落到词尾，此刻 offset 处
        // 是非词字符/EOF、前一字符是词字符 → 选中终止于此的前一个词。期望由实算推导
        // （K143）：逐例列出显式区间，不自算。
        let cases: &[(&str, usize, Range<usize>)] = &[
            ("abc def", 3, 0..3),      // 词「abc」后接空格 → [0,3)
            ("abc\ndef", 3, 0..3),     // 词「abc」后接换行 → [0,3)
            ("abc", 3, 0..3),          // 文档结尾（末字符是词，offset=len）→ [0,3)
            ("abc;def", 3, 0..3),      // 词后紧贴标点（既定取舍：同样选前词）→ [0,3)
            ("中文，测试", 6, 0..6),    // 全角词尾边界（词后接全角逗号）→ [0,6)
        ];
        for (text, off, expect) in cases {
            let b = Buffer::new(text);
            let r = word_range_at(b.text(), *off);
            assert_eq!(r, *expect, "text={text:?} off={off}");
        }
    }

    #[test]
    fn word_range_at_boundary_obeys_word_char_neighbors() {
        // 词边界不变量：词首前一字符非词字符、词尾后一字符非词字符（find 整词判定
        // `char_before/after` 同构）——保证与 Ctrl+←→ 对这些分隔符的处理不矛盾。
        for (text, word) in [
            ("say hello_world; end", "hello_world"),
            ("中文，测试", "中文"),
            ("foo_bar_baz", "foo_bar_baz"),
        ] {
            let start = text.find(word).unwrap();
            let end = start + word.len();
            let b = Buffer::new(text);
            let rope = b.text();
            let r = word_range_at(rope, start);
            assert_eq!(r, start..end, "text={text:?}");
            // 词首 `start` 处的字符是词字符、其前不是（或无）。
            assert!(is_word_char(next_char(rope, start).unwrap()));
            if start > 0 {
                assert!(
                    !is_word_char(prev_char(rope, start).unwrap()),
                    "词首前一字符应非词字符"
                );
            }
            // 词尾 `end-1` 词字符、其后非词字符（或无）。
            assert!(is_word_char(prev_char(rope, end).unwrap()));
            if end < rope.len() {
                assert!(
                    !is_word_char(next_char(rope, end).unwrap()),
                    "词尾后一字符应非词字符"
                );
            }
        }
    }
}
