//! `markdown::view`：Markdown 预览视图层（M5-B5 P4-2 收口后仅剩**共享助手**）。
//!
//! M5-B5「统一文档层」终态（P4-2）：A 侧 Markdown 预览引擎 `MarkdownPreview`
//!（gateway/epub/row/table 宿主与 `view/tests*`）已整体删除——MD 与 EPUB 全部走
//! **WYSIWYG（`wysiwyg` 的 Doc+shard 管线 + 只读宿主）** 单一引擎。本模块只保留
//! 被 `wysiwyg` / `layout` 仍引用的最小共享面：
//! - `style`：排版参数快照 [`style::StyleParams`]（`WyTheme` 由它一次性派生）；
//! - `dimensions`：图片头尺寸嗅探（`image_dimensions*`，EPUB 内存图与 WYSIWYG 复用）；
//! - 本文件：`selection_color`（选区背景，与 WYSIWYG 共用一款）与 `find_text_range`
//!   （搜索命中文本定位，`WyEditor::highlight_search` 复用）。
//!
//! `expand_bg_over_whitespace`（行内代码 pill 空白扩展）已迁至 `layout`。
//! 其余预览引擎代码全部删除（含 `MarkdownPreview` / `PreviewSrc` / `TextCtx` /
//! `NoteCtx` 等公共与测试面）。

pub mod dimensions;
pub mod style;

use std::ops::Range;

use gpui::{App, Hsla};

/// 文本选择的背景色（半透明蓝，浅/暗主题各一版；与搜索高亮同法，非主题强调色）。
/// WYSIWYG(`markdown/wysiwyg`) 共用同一款，保证「选区背景色」全局一致。
/// 已收编：读 `ui::theme::ColorScheme::doc_selection_bg`（与 PDF 阅读器同 token，明暗两值
/// = 本函数收编前原值，零观感变化）。
pub fn selection_color(cx: &App) -> Hsla {
    ui::theme::Theme::global(cx).colors.doc_selection_bg.into()
}

/// 在 `text` 内查找第一个忽略大小写命中 `needle` 的字节区间；未命中返回 `None`。
/// 用于搜索跳转为命中**文本**着色（非整行）。
///
/// - ASCII 快路径：`as_bytes().windows(..).eq_ignore_ascii_case` 零分配逐字节比较，
///   两侧均忽略 ASCII 大小写（不再像旧实现那样 `to_ascii_lowercase()` 分配整串副本、
///   且只小写化 `text` 而漏掉大写 `needle`）；
/// - 非 ASCII：一次性构造 text/needle **两侧**小写副本 + 原始字符边界表，在折叠串上
///   `find` 后映射回原始字节区间。正确处理 `İ` 等小写展开成多个码点的字符（不再按
///   `needle.chars().count()` 取等长候选而漏匹配），且不逐字符分配 `String`。
pub fn find_text_range(text: &str, needle: &str) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    if text.is_ascii() && needle.is_ascii() {
        let hay = text.as_bytes();
        let ndl = needle.as_bytes();
        if ndl.len() > hay.len() {
            return None;
        }
        return hay
            .windows(ndl.len())
            .position(|w| w.eq_ignore_ascii_case(ndl))
            .map(|i| i..i + ndl.len());
    }
    // 非 ASCII：一次性折叠全文，并记录每个原始字符折叠后的字节终点与原始字节终点。
    let mut folded = String::with_capacity(text.len());
    let mut bounds: Vec<(usize, usize)> = Vec::new();
    for (idx, ch) in text.char_indices() {
        for lc in ch.to_lowercase() {
            folded.push(lc);
        }
        bounds.push((folded.len(), idx + ch.len_utf8()));
    }
    // needle 按同一规则折叠（处理大写/展开字符，如 `İSTANBUL` → `i\u{307}stanbul`）。
    let mut folded_needle = String::with_capacity(needle.len());
    for ch in needle.chars() {
        for lc in ch.to_lowercase() {
            folded_needle.push(lc);
        }
    }
    if folded_needle.is_empty() {
        return None;
    }
    let start_f = folded.find(&folded_needle)?;
    let end_f = start_f + folded_needle.len();
    // 起点所在原始字符：首个折叠终点 > start_f 的字符；其原始起点 = 前一字符的原始终点。
    let start_ci = bounds.partition_point(|&(fend, _)| fend <= start_f);
    let orig_start = if start_ci == 0 {
        0
    } else {
        bounds[start_ci - 1].1
    };
    // 终点所在原始字符：首个折叠终点 >= end_f 的字符。
    let end_ci = bounds.partition_point(|&(fend, _)| fend < end_f);
    let orig_end = bounds.get(end_ci).map(|&(_, oe)| oe)?;
    Some(orig_start..orig_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_text_range_unicode_expansion_and_combining() {
        // `İ` (U+0130) 小写展开为 `i` + 组合点 U+0307：
        let i_dot = "İ";
        let folded = i_dot.to_lowercase();
        assert_eq!(folded, "i\u{307}");
        assert_eq!(find_text_range("aİb", &folded), Some(1..3));
        assert_eq!(find_text_range("İstanbul", &folded), Some(0..2));
        let needle = format!("{folded}stanbul");
        assert_eq!(
            find_text_range("İstanbul", &needle),
            Some(0.."İstanbul".len())
        );
        // 组合字符（分解形式）按字节原样定位：
        let decomposed = "Cafe\u{301} au lait";
        let needle = "cafe\u{301}";
        let range = find_text_range(decomposed, needle).expect("应命中组合字符");
        assert_eq!(range, 0.."Cafe\u{301}".len());
        assert_eq!(&decomposed[range], "Cafe\u{301}");
        // 普通多字节中文 + 大小写混排：
        let s = "前言 ABC 中文 xyz 结束";
        assert_eq!(find_text_range(s, "abc"), Some(7..10));
        assert_eq!(find_text_range(s, "中文 xyz"), Some(s.find("中文 xyz").unwrap()..s.find("中文 xyz").unwrap() + "中文 xyz".len()));
        assert_eq!(find_text_range(s, "不存在"), None);
        assert_eq!(find_text_range("abc", ""), None);
    }

    #[test]
    fn find_text_range_folds_needle_when_text_is_non_ascii() {
        // 非 ASCII 文本走折叠分支时，needle 也必须按同一规则折叠（两侧忽略大小写）。
        // 演算：`中文 ` = 3+3+1 = 7 字节，`ABC` 位于 7..10。
        assert_eq!(find_text_range("中文 ABC", "ABC"), Some(7..10));
        assert_eq!(find_text_range("中文 ABC", "abc"), Some(7..10));
        // 演算：`İSTANBUL` 折叠为 `i\u{307}stanbul`，与 `İstanbul` 折叠串一致 → 整串命中。
        assert_eq!(
            find_text_range("İstanbul", "İSTANBUL"),
            Some(0.."İstanbul".len())
        );
        assert_eq!(
            find_text_range("İstanbul", "STANBUL"),
            Some(2.."İstanbul".len())
        );
    }

    #[test]
    fn find_text_range_long_text_case_insensitive() {
        let long_ascii = format!("{}NEEDLE{}", "x".repeat(200_000), "y".repeat(50_000));
        // ASCII 快路径由 `as_bytes().windows(..).eq_ignore_ascii_case` 实现（零分配）；
        // 断言两侧均忽略大小写（大写/混合 needle 也命中），旧实现先
        // `to_ascii_lowercase()` 分配整串副本、且只小写化 text，这些断言会红。
        for needle in ["needle", "NEEDLE", "NeEdLe"] {
            let r = find_text_range(&long_ascii, needle).expect("长文本应命中");
            assert_eq!(r, 200_000..200_006);
            assert_eq!(&long_ascii[r], "NEEDLE");
        }
        assert_eq!(find_text_range("short", "needle-longer"), None);
        // 长非 ASCII 文本：一次性折叠后命中尾部。
        let long_uni = format!("{}İstanbul", "中文".repeat(20_000));
        let start = long_uni.len() - "İstanbul".len();
        let needle = format!("{}stanbul", "İ".to_lowercase());
        let r = find_text_range(&long_uni, &needle).expect("长 Unicode 文本应命中");
        assert_eq!(r, start..long_uni.len());
    }
}
