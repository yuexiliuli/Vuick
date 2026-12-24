//! 行级 Markdown 解析：把源码**逐行**转成渲染行（[`Row`]）。
//!
//! 从 `parser`（行扫描器 + 块索引 + 引用索引 + 增量分析）拆出的「行解析」部分
//! （2026-09-24 重构）：只负责「一行 / 少数连续行（代码围栏 / GFM 表格）→ [`Row`]」
//! 的纯解析与行内清理，无状态、无增量；块索引 / 增量 / 引用索引见 `parser`
//! （`blocks*` / `citations` 经门面重导出）。

use std::ops::Range;

use gpui::{Image, SharedString};

use super::cells;
use super::cells::is_backslash_escaped;
use super::inline_style::blockquote_prefix;
use super::recognition::Seek;

#[cfg(test)]
thread_local! {
    pub(crate) static INLINE_SCAN_PROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 样式段列表：`(字节区间, 样式类别)`（行内解析的通用产物）。
pub(crate) type StyledRuns = Vec<(Range<usize>, RunKind)>;
/// [`inline_style_mapped`] 的返回：渲染文本 + 样式段 + 渲染→源字节映射表。
pub(crate) type MappedStyleResult = (SharedString, StyledRuns, Vec<usize>);
/// 脚注标记：`(字节区间, 注记号)`。
pub(crate) type NoteMarkers = Vec<(Range<usize>, usize)>;
/// [`extract_notes`] 的返回：清理文本 + 样式段 + 正文引用 + 定义标记。
pub(crate) type ExtractNotesResult = (SharedString, StyledRuns, NoteMarkers, NoteMarkers);

/// 渲染行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// 普通段落
    Paragraph,
    /// 标题（1..=6 级）
    Heading(u8),
    /// 代码块内的行
    Code,
    /// 引述
    Quote,
    /// 列表项
    Bullet,
    /// 水平分隔线
    Rule,
    /// GFM 表格（一个行 = 整个表格，结构见 [`Row::table`]）
    Table,
    /// 独立图片行（`![alt](src)`，src 在 [`Row::src`]）
    Image,
    /// 空行（作为行间留白）
    Blank,
}

/// 行内样式段类型（当前 v1 渲染按行统一着色，暂不逐段消费，预留给后续增强）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    Bold,
    Italic,
    InlineCode,
    Strikethrough,
    /// 行内链接 `[text](url)`：渲染为链接文字（去掉 URL 与括号）。
    Link,
    /// 行内图片 `![alt](url)`：渲染为 alt 文字。
    Image,
    /// 脚注标记 `[n]`（由 [`extract_notes`] 从 `[^n]`/`[!n]` 剥记号时登记）：
    /// 静态渲染成 accent 高亮色（对齐 A 侧预览 `link_color = p.accent`）。与
    /// `Row.notes`/`Row.note_defs` 同区间同位置——两处共用同一「显示区间」语义。
    NoteMarker,
}

/// 表格列对齐（从分隔行 `:---:` / `---:` 解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

/// 渲染行对齐方式（EPUB 排版指令 `%%ALIGN:X%%` 驱动）：None = 跟随默认左对齐。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAlign {
    Left,
    Center,
    Right,
}

/// GFM 表格结构：表头 + 数据行 + 每列对齐。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableData {
    /// 表头单元格文本（已做行内记号清理）。
    pub header: Vec<SharedString>,
    /// 数据行；每行与表头同列数（不足补空串）。
    pub rows: Vec<Vec<SharedString>>,
    /// 每列对齐（与表头列数对齐）。
    pub aligns: Vec<TableAlign>,
}

/// 渲染行的"额外载荷"——只对少数行非 None：
/// - [`RowKind::Code`] → [`RowPayload::Code`]
/// - [`RowKind::Image`] → [`RowPayload::Image`]
/// - [`RowKind::Table`] → [`RowPayload::Table`]
///
/// 装箱保存：普通段落/标题/引述/列表行绝大多数是文本 + 行内样式，
/// 若把这些罕见字段内联进 [`Row`]，每行都要背 72B+（16 万行 ≈ 10MB+）。
/// 装箱后每行只占一个指针（8B），罕见行多一次堆分配（本来就稀少，可忽略）。
#[derive(Debug, Clone)]
pub enum RowPayload {
    /// 代码块内所有源码行（逐行渲染成连续块）+ 围栏语言标记（用于语法着色；
    /// `None` = 无语言标记，按纯文本渲染）。
    Code {
        code_lines: Vec<SharedString>,
        language: Option<SharedString>,
    },
    /// 独立图片行：源 + 固有尺寸 + 内存图数据（EPUB 不落盘场景）。
    Image {
        src: SharedString,
        img_w: Option<u32>,
        img_h: Option<u32>,
        img_data: Option<std::sync::Arc<Image>>,
    },
    /// 表格（一个渲染行 = 整张表）。
    Table(TableData),
}

/// 图片行载荷的只读视图（非图片行返回 None）。
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // 固有尺寸字段：预览引擎已删后仅 parse 测试消费
pub struct ImageInfo<'a> {
    pub src: &'a SharedString,
    pub img_w: Option<u32>,
    pub img_h: Option<u32>,
    pub img_data: Option<&'a std::sync::Arc<Image>>,
}

/// 一个渲染行：文本 + 类型 + 可选的行内样式段 + 列表前缀。
#[derive(Debug, Clone)]
pub struct Row {
    /// 渲染文本（已去除常见内联记号：`**` / `` ` `` 等）
    pub text: SharedString,
    pub kind: RowKind,
    /// 该渲染行覆盖的源码起始行号（0 基）。用于搜索跳转等「行→渲染行」映射。
    pub src_line: usize,
    /// 行内样式段（字节区间 → 类型）
    #[allow(dead_code)]
    pub runs: Vec<(Range<usize>, RunKind)>,
    /// 列表前缀，如 "•" 或有序 "1."
    pub prefix: Option<SharedString>,
    /// 稀有字段（代码块行 / 图片行 / 表格行）装箱保存，普通行不背上这些字段。
    pub payload: Option<Box<RowPayload>>,
    /// 行对齐（EPUB 排版指令 `%%ALIGN:X%%`；None = 默认左对齐）。
    pub align: Option<RowAlign>,
    /// 行内注记标记：`(字节区间, 注记号)`（EPUB 脚注 `[^n]` 的悬浮卡片/跳转用）。
    /// 区间相对 `text`；标记显示成 `[n]`（`^` 已剥掉）。
    pub notes: Vec<(Range<usize>, usize)>,
    /// 注释**定义**标记：`(字节区间, 注记号)`（EPUB「注释」章 `p.note` 的 `[!n]`，
    /// 逆跳到文内对应位置用）。显示成 `[n]`（`!` 已剥掉）。
    pub note_defs: Vec<(Range<usize>, usize)>,
    /// 每个内容行的 `>` 前缀源字节偏移（暂无用途，后续阶段用）。
    pub quoted: Option<Vec<usize>>,
}

impl Row {
    fn new(
        text: &str,
        kind: RowKind,
        runs: Vec<(Range<usize>, RunKind)>,
        prefix: Option<SharedString>,
    ) -> Self {
        Self {
            text: text.into(),
            kind,
            src_line: 0,
            runs,
            prefix,
            payload: None,
            align: None,
            notes: Vec::new(),
            note_defs: Vec::new(),
            quoted: None,
        }
    }

    /// 记录该渲染行对应的源码起始行号（解析时填充）。
    fn with_line(mut self, line: usize) -> Self {
        self.src_line = line;
        self
    }

    /// 记录行对齐 + 行内注记标记 + 注释定义标记（解析时填充）。
    fn with_format(
        mut self,
        align: Option<RowAlign>,
        notes: Vec<(Range<usize>, usize)>,
        note_defs: Vec<(Range<usize>, usize)>,
    ) -> Self {
        self.align = align;
        self.notes = notes;
        self.note_defs = note_defs;
        self
    }

    /// 代码块行：整个围栏折叠成一个 [RowKind::Code] 渲染行（逐行渲染成连续块）。
    /// `language`：围栏首行语言标记（如 ` ```rust ` → `"rust"`），None 表示无标记。
    fn code_block(lines: Vec<SharedString>, language: Option<SharedString>) -> Self {
        let text = lines.first().cloned().unwrap_or_default();
        Self {
            text,
            kind: RowKind::Code,
            src_line: 0,
            runs: Vec::new(),
            prefix: None,
            payload: Some(Box::new(RowPayload::Code {
                code_lines: lines,
                language,
            })),
            align: None,
            notes: Vec::new(),
            note_defs: Vec::new(),
            quoted: None,
        }
    }

    /// 表格行：整个表格折叠成一个 [`RowKind::Table`] 渲染行。
    fn with_table(table: TableData) -> Self {
        Self {
            text: SharedString::from(""),
            kind: RowKind::Table,
            src_line: 0,
            runs: Vec::new(),
            prefix: None,
            payload: Some(Box::new(RowPayload::Table(table))),
            align: None,
            notes: Vec::new(),
            note_defs: Vec::new(),
            quoted: None,
        }
    }

    /// 图片行：`![alt](src)`，文本为 alt（可空），src 另存。
    fn new_image(alt: &str, src: &str) -> Self {
        Self {
            text: alt.into(),
            kind: RowKind::Image,
            src_line: 0,
            runs: Vec::new(),
            prefix: None,
            payload: Some(Box::new(RowPayload::Image {
                src: src.into(),
                img_w: None,
                img_h: None,
                img_data: None,
            })),
            align: None,
            notes: Vec::new(),
            note_defs: Vec::new(),
            quoted: None,
        }
    }

    /// 代码块的所有源码行（非 [`RowKind::Code`] 行返回空切片）。
    pub fn code_lines(&self) -> &[SharedString] {
        match &self.payload {
            Some(p) => match &**p {
                RowPayload::Code { code_lines, .. } => code_lines,
                _ => &[],
            },
            None => &[],
        }
    }

    /// 代码块的语言标记（围栏首行信息串，如 ` ```rust ` → "rust"；
    /// 无标记或非代码行返回 `None`）。用于预览代码块的语法着色。
    pub fn code_language(&self) -> Option<&str> {
        match &self.payload {
            Some(p) => match &**p {
                RowPayload::Code { language, .. } => language.as_deref(),
                _ => None,
            },
            None => None,
        }
    }

    /// 表格结构（仅 [`RowKind::Table`] 行）。
    pub fn table(&self) -> Option<&TableData> {
        match &self.payload {
            Some(p) => match &**p {
                RowPayload::Table(t) => Some(t),
                _ => None,
            },
            None => None,
        }
    }

    /// 图片行载荷（仅 [`RowKind::Image`] 行）。
    pub fn image(&self) -> Option<ImageInfo<'_>> {
        match &self.payload {
            Some(p) => match &**p {
                RowPayload::Image {
                    src,
                    img_w,
                    img_h,
                    img_data,
                } => Some(ImageInfo {
                    src,
                    img_w: *img_w,
                    img_h: *img_h,
                    img_data: img_data.as_ref(),
                }),
                _ => None,
            },
            None => None,
        }
    }
}

/// 一次行内记号匹配：整体源区间 + 内部（渲染文本）源区间 + 样式类型。
struct InlineMatch {
    span: Range<usize>,
    inner: Range<usize>,
    kind: RunKind,
}

/// 在字节位置 `i`（须为 UTF-8 字符边界）尝试所有行内记号，按原正则的优先级
/// 顺序：代码 → 粗体 → 删除线 → 斜体 → 图片 → 链接。所有 delimiter 都跳过
/// 奇数反斜杠转义的写法（`\*` / `` \` `` / `\[` / `\]` / `\)` 等）。
///
/// `nxt_rb`/`nxt_rp` 是 `]` / `)` 的摊还 O(1) 游标（查询起点随主循环单调不减）：
/// 大量未闭合 `[` / `(` 时不再对尾部反复重扫（旧 O(L²) 病态，2026-12-21）。
fn inline_match_at<F, G>(
    src: &str,
    i: usize,
    nxt_rb: &mut Seek<F>,
    nxt_rp: &mut Seek<G>,
) -> Option<InlineMatch>
where
    F: Fn(usize) -> bool,
    G: Fn(usize) -> bool,
{
    let b = src.as_bytes();
    let len = b.len();
    let c = *b.get(i)?;

    // 行内代码：`...`（内容非空、不含换行；delimiter 跳过转义）
    if c == b'`' && !is_backslash_escaped(b, i) {
        let mut j = i + 1;
        while j < len {
            match b[j] {
                b'\n' => break,
                b'`' if !is_backslash_escaped(b, j) => {
                    if j > i + 1 {
                        return Some(InlineMatch {
                            span: i..j + 1,
                            inner: i + 1..j,
                            kind: RunKind::InlineCode,
                        });
                    }
                    break;
                }
                _ => {}
            }
            j += 1;
        }
    }

    // 粗体：**...**（内容非空、不含未转义的 `*` 与换行）
    if c == b'*'
        && b.get(i + 1) == Some(&b'*')
        && !is_backslash_escaped(b, i)
        && !is_backslash_escaped(b, i + 1)
    {
        let start = i + 2;
        let mut j = start;
        while j < len {
            if b[j] == b'\n' {
                break;
            }
            if b[j] == b'*' {
                if is_backslash_escaped(b, j) {
                    j += 1;
                    continue;
                }
                if b.get(j + 1) == Some(&b'*') && !is_backslash_escaped(b, j + 1) {
                    if j > start {
                        return Some(InlineMatch {
                            span: i..j + 2,
                            inner: start..j,
                            kind: RunKind::Bold,
                        });
                    }
                    break;
                }
                break;
            }
            j += 1;
        }
    }

    // 删除线：~~...~~
    if c == b'~'
        && b.get(i + 1) == Some(&b'~')
        && !is_backslash_escaped(b, i)
        && !is_backslash_escaped(b, i + 1)
    {
        let start = i + 2;
        let mut j = start;
        while j < len {
            if b[j] == b'\n' {
                break;
            }
            if b[j] == b'~' {
                if is_backslash_escaped(b, j) {
                    j += 1;
                    continue;
                }
                if b.get(j + 1) == Some(&b'~') && !is_backslash_escaped(b, j + 1) {
                    if j > start {
                        return Some(InlineMatch {
                            span: i..j + 2,
                            inner: start..j,
                            kind: RunKind::Strikethrough,
                        });
                    }
                    break;
                }
                break;
            }
            j += 1;
        }
    }

    // 斜体：*...*
    if c == b'*' && !is_backslash_escaped(b, i) {
        let start = i + 1;
        let mut j = start;
        while j < len {
            if b[j] == b'\n' {
                break;
            }
            if b[j] == b'*' {
                if is_backslash_escaped(b, j) {
                    j += 1;
                    continue;
                }
                if j > start {
                    return Some(InlineMatch {
                        span: i..j + 1,
                        inner: start..j,
                        kind: RunKind::Italic,
                    });
                }
                break;
            }
            j += 1;
        }
    }

    // 图片 / 链接：`![alt](src)` / `[text](url)`；`]` 结束 alt/text（跳过转义），
    // 随后必须紧跟 `(`，`)` 结束 src（跳过转义，src 内不含换行）。
    let (icon_start, content_start, allow_empty, kind) =
        if c == b'!' && b.get(i + 1) == Some(&b'[') && !is_backslash_escaped(b, i) {
            (i, i + 2, true, RunKind::Image)
        } else if c == b'[' && !is_backslash_escaped(b, i) {
            (i, i + 1, false, RunKind::Link)
        } else {
            return None;
        };
    let close_bracket = nxt_rb.closer(content_start)?;
    if !allow_empty && close_bracket == content_start {
        return None;
    }
    if b.get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    // `)` 闭包抑制换行：游标谓词同时命中换行，命中换行即视为本行内未闭合。
    let close_paren = match nxt_rp.closer(close_bracket + 2) {
        Some(k) if b[k] == b')' => k,
        _ => return None,
    };
    Some(InlineMatch {
        span: icon_start..close_paren + 1,
        inner: content_start..close_bracket,
        kind,
    })
}

/// 清理内联记号并收集行内样式段：
/// `` `代码` `` → 代码；`**粗体**` → 粗体；`*斜体*` → 斜体；
/// `~~删除~~` → 删除线；`[文字](url)` → 链接文字；`![alt](url)` → alt。
pub(crate) fn inline_style(src: &str) -> (SharedString, Vec<(Range<usize>, RunKind)>) {
    let (out, runs, _map) = inline_style_mapped(src);
    (out, runs)
}

/// [`inline_style`] 的映射变体：额外返回 **渲染字节 → 源字节** 的映射表，供
/// 实时预览编辑（WYSIWYG）把「渲染位置 → 光标落点的源码字节」换算。
///
/// `map` 长度恒为 `out.len()+1`：`map[r]` = 渲染文本第 `r` 个字节对应的源字节
/// （相对 `src`），`map[out.len()]` = `src.len()`（行尾哨兵）。
///
/// `pub(crate)`：底座 `markdown::doc` 复用它给统一行 [`DocRow`] 装配编辑映射。
pub(crate) fn inline_style_mapped(src: &str) -> MappedStyleResult {
    // 快路径：所有行内记号都以 `` ` `` / `*` / `~` / `[` 起始。一行不含这些
    // 字节 → 必然零匹配 → 直拷原文 + 恒等映射（与慢路径零匹配产物逐字节一致）。
    if !src.bytes().any(|b| matches!(b, b'`' | b'*' | b'~' | b'[')) {
        let map: Vec<usize> = (0..=src.len()).collect();
        return (src.into(), Vec::new(), map);
    }
    let mut out = String::with_capacity(src.len());
    let mut runs = Vec::new();
    let mut map: Vec<usize> = Vec::with_capacity(src.len() + 1);
    // `]`/`)` 的摊还游标：未闭合 `[`/`(` 成片时每字节最多扫描一次。
    let b = src.as_bytes();
    let mut nxt_rb = Seek::new(b.len(), |k: usize| {
        #[cfg(test)]
        INLINE_SCAN_PROBES.with(|c| c.set(c.get() + 1));
        b[k] == b']' && !is_backslash_escaped(b, k)
    });
    let mut nxt_rp = Seek::new(b.len(), |k: usize| {
        #[cfg(test)]
        INLINE_SCAN_PROBES.with(|c| c.set(c.get() + 1));
        b[k] == b'\n' || (b[k] == b')' && !is_backslash_escaped(b, k))
    });
    let mut last = 0usize;
    let mut pos = 0usize;
    while pos < src.len() {
        if let Some(m) = inline_match_at(src, pos, &mut nxt_rb, &mut nxt_rp) {
            // 记号前的普通文本：直拷，map 一一对应。
            for (i, _) in src[last..m.span.start].bytes().enumerate() {
                map.push(last + i);
            }
            out.push_str(&src[last..m.span.start]);
            let inner = &src[m.inner.clone()];
            for i in 0..inner.len() {
                map.push(m.inner.start + i);
            }
            let start = out.len();
            out.push_str(inner);
            runs.push((start..out.len(), m.kind));
            last = m.span.end;
            pos = last;
        } else {
            pos += src[pos..]
                .chars()
                .next()
                .map(|ch| ch.len_utf8())
                .unwrap_or(1);
        }
    }
    for (i, _) in src[last..].bytes().enumerate() {
        map.push(last + i);
    }
    out.push_str(&src[last..]);
    map.push(src.len());
    (out.into(), runs, map)
}

/// 解析行首的 EPUB 对齐指令 `%%ALIGN:X%%`（仅 EPUB 转换器产出；普通正文不会出现）。
/// 命中返回 `(Some(对齐), 指令剥掉后的剩余行)`，否则 `(None, 原行)`。
/// 指令与内容**同一行**（`%%ALIGN:RIGHT%%内容`）——这样该行仍是一个普通块，
/// `scan_blocks`/增量/窗口切片不需要任何额外坐标处理，块数与字节边界天然一致。
pub(crate) fn strip_align_directive(line: &str) -> (Option<RowAlign>, &str) {
    const PREFIX: &str = "%%ALIGN:";
    let Some(rest) = line.strip_prefix(PREFIX) else {
        return (None, line);
    };
    let Some(close) = rest.find("%%") else {
        return (None, line);
    };
    let name = &rest[..close];
    let align = match name {
        "LEFT" => Some(RowAlign::Left),
        "CENTER" => Some(RowAlign::Center),
        "RIGHT" => Some(RowAlign::Right),
        _ => return (None, line),
    };
    (align, &rest[close + 2..])
}

/// 把行内脚注标记从文本中识别出来：
/// - `[^<数字>]`：正文脚注引用（`Row.notes`，悬浮/跳到注释章）；
/// - `[!<数字>]`：注释**定义**（`Row.note_defs`，跳到文内对应位置）。
///
/// 显示文本都剥掉标记字符（`[^1]`/`[!1]` → `[1]`），记录 `(字节区间, 注记号)`；
/// `InlineCode` 样式段内的 `[^1]`/`[!1]` 视为代码字面量，整体跳过（不删字符、不登记）。
/// 既有样式段按每个 marker 删除的 1 字节做区间变换（start/end 独立按是否 > cut 左移，
/// 覆盖 start==cut 与包含 marker 的 run）。
pub(crate) fn extract_notes(
    text: SharedString,
    runs: Vec<(Range<usize>, RunKind)>,
) -> ExtractNotesResult {
    let (out, runs, notes, note_defs, _map) = extract_notes_core(text.as_ref(), runs, None);
    (out.into(), runs, notes, note_defs)
}

/// [`extract_notes`] 的映射变体：同时把输入的「渲染字节 → 源字节」映射表按同一套
/// 删字符语义裁剪，返回 `(输出文本, 样式段, 新映射, 正文引用, 定义标记)`。
/// 新映射长度恒为 `输出文本.len()+1`；末项哨兵保留输入映射的源段尾。
pub(crate) fn extract_notes_mapped(
    text: SharedString,
    runs: Vec<(Range<usize>, RunKind)>,
    map: &[usize],
) -> (SharedString, StyledRuns, Vec<usize>, NoteMarkers, NoteMarkers) {
    let (out, runs, notes, note_defs, out_map) =
        extract_notes_core(text.as_ref(), runs, Some(map));
    (out.into(), runs, out_map, notes, note_defs)
}

/// [`extract_notes`] / [`extract_notes_mapped`] 的共同实现。
fn extract_notes_core(
    src: &str,
    runs: Vec<(Range<usize>, RunKind)>,
    map: Option<&[usize]>,
) -> (String, StyledRuns, NoteMarkers, NoteMarkers, Vec<usize>) {
    let mut out = String::with_capacity(src.len());
    let mut notes: Vec<(Range<usize>, usize)> = Vec::new();
    let mut note_defs: Vec<(Range<usize>, usize)> = Vec::new();
    let mut out_map: Vec<usize> = if map.is_some() {
        Vec::with_capacity(src.len() + 1)
    } else {
        Vec::new()
    };
    // 注记标记 `[n]` 静态 accent 高亮（回归：P4-2 注记迁入 WYSIWYG 后标号变回正文色）。
    // 标记的显示区间（`out` 的当前字节位）就地收集成 `RunKind::NoteMarker`，循环后与
    // 既有 runs 做无重叠 break-merge（同 WYSIWYG `shape::style_links_in_runs` 的切分），
    // 防止「标记嵌在加粗/链接里」时 `runs_to_text_runs` 的顺延 `i` 把后加的标记 run
    // 吞掉 → 高亮丢失。
    let mut marker_runs: Vec<(Range<usize>, RunKind)> = Vec::new();
    // 所有 marker 的源起点（按出现顺序升序），用于末尾一次线性变换既有 runs，
    // 不再每遇一个 marker 就扫全部 runs（O(R·M)）。
    let mut marker_cuts: Vec<usize> = Vec::new();
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    // `runs` 按 start 升序且互不重叠；marker 扫描位置单调递增，游标线性推进，
    // 避免每个 marker 都遍历全 runs（O(R·M)）。
    let mut run_cursor = 0usize;
    let mut ci = 0usize;
    while ci < chars.len() {
        let (idx, ch) = chars[ci];
        if ch == '[' {
            // 形如 `[^digits]` 或 `[!digits]`
            let is_note = chars.get(ci + 1).is_some_and(|&(_, c)| c == '^');
            let is_def = chars.get(ci + 1).is_some_and(|&(_, c)| c == '!');
            if is_note || is_def {
                let mut nxt = ci + 2;
                let dstart = nxt;
                while let Some(&(_, d)) = chars.get(nxt) {
                    if d.is_ascii_digit() {
                        nxt += 1;
                    } else {
                        break;
                    }
                }
                if nxt > dstart && chars.get(nxt).is_some_and(|&(_, c)| c == ']') {
                    let marker_src_end = chars[nxt].0 + 1;
                    // InlineCode 段内的标记是代码字面量：按普通字符原样输出。
                    while run_cursor < runs.len() && runs[run_cursor].0.end <= idx {
                        run_cursor += 1;
                    }
                    let in_code = run_cursor < runs.len()
                        && runs[run_cursor].1 == RunKind::InlineCode
                        && runs[run_cursor].0.start <= idx
                        && marker_src_end <= runs[run_cursor].0.end;
                    if !in_code {
                        let digits: String =
                            src[chars[dstart].0..chars[nxt - 1].0 + 1].chars().collect();
                        let n: usize = digits.parse().unwrap_or(0);
                        let mark_start = out.len();
                        out.push('[');
                        if let Some(m) = map {
                            out_map.push(m.get(idx).copied().unwrap_or(idx));
                        }
                        for &(d_idx, d_ch) in &chars[dstart..nxt] {
                            if let Some(m) = map {
                                for b in 0..d_ch.len_utf8() {
                                    let p = d_idx + b;
                                    out_map.push(m.get(p).copied().unwrap_or(p));
                                }
                            }
                            out.push(d_ch);
                        }
                        out.push(']');
                        if let Some(m) = map {
                            let p = chars[nxt].0;
                            out_map.push(m.get(p).copied().unwrap_or(p));
                        }
                        let mark_end = out.len();
                        let entry = (mark_start..mark_end, n);
                        marker_runs.push((mark_start..mark_end, RunKind::NoteMarker));
                        marker_cuts.push(idx);
                        if is_def {
                            note_defs.push(entry);
                        } else {
                            notes.push(entry);
                        }
                        ci = nxt + 1;
                        continue;
                    }
                }
            }
        }
        out.push(ch);
        if let Some(m) = map {
            for b in 0..ch.len_utf8() {
                let p = idx + b;
                out_map.push(m.get(p).copied().unwrap_or(p));
            }
        }
        ci += 1;
    }
    if let Some(m) = map {
        out_map.push(*m.last().unwrap_or(&src.len()));
    }
    // 一次变换既有 runs：按 marker 源起点做「删除字节计数」映射；start/end 独立判断
    // 是否 > cut（start==cut 的 `[` 仍保留在原位，不减）。
    let runs: Vec<(Range<usize>, RunKind)> = if marker_cuts.is_empty() {
        runs
    } else {
        runs.into_iter()
            .filter_map(|(rg, kind)| {
                let shift = |p: usize| p - marker_cuts.partition_point(|&c| c < p);
                let s = shift(rg.start);
                let e = shift(rg.end);
                (s < e).then_some((s..e, kind))
            })
            .collect()
    };
    let runs = merge_marker_runs(out.len(), runs, &marker_runs);
    (out, runs, notes, note_defs, out_map)
}

/// 把注记标记区间以 [`RunKind::NoteMarker`] 并入既有 runs，产出**互不重叠**的样式段：
/// 段内被标记区间**整段**覆盖 → NoteMarker（标记优先），否则取覆盖它的既有 run
/// （加粗/链接等）；两不沾 → 普通文本。边界取「既有 run 边界 ∪ 标记区间边界」，
/// 指针随分段端点单调推进（线性于 runs+markers，不再每段线性 find）。
fn merge_marker_runs(
    text_len: usize,
    old: Vec<(Range<usize>, RunKind)>,
    extra: &[(Range<usize>, RunKind)],
) -> Vec<(Range<usize>, RunKind)> {
    if extra.is_empty() {
        return old;
    }
    let mut breaks: Vec<usize> = Vec::with_capacity(2 + 2 * (old.len() + extra.len()));
    breaks.push(0);
    breaks.push(text_len);
    for (rg, _) in &old {
        breaks.push(rg.start.min(text_len));
        breaks.push(rg.end.min(text_len));
    }
    for (rg, _) in extra {
        breaks.push(rg.start.min(text_len));
        breaks.push(rg.end.min(text_len));
    }
    breaks.sort_unstable();
    breaks.dedup();
    let mut out: Vec<(Range<usize>, RunKind)> = Vec::new();
    let mut ei = 0usize;
    let mut oi = 0usize;
    for w in breaks.windows(2) {
        let a = w[0];
        let b = w[1];
        if a >= b {
            continue;
        }
        while ei < extra.len() && extra[ei].0.end <= a {
            ei += 1;
        }
        if ei < extra.len() && extra[ei].0.start <= a && b <= extra[ei].0.end {
            out.push((a..b, extra[ei].1));
            continue;
        }
        while oi < old.len() && old[oi].0.end <= a {
            oi += 1;
        }
        if oi < old.len() && old[oi].0.start <= a && b <= old[oi].0.end {
            out.push((a..b, old[oi].1));
        }
    }
    out
}

/// 预览解析器的 ATX 标题判定：`#{1,6}` 后跟非空内容即标题（保留无空格
/// `#中文标题` 写法）；排除 Rust 属性 / 内嵌属性 / Shebang（`#[...]`、
/// `#![...]`、`#!...`）——`#` 后紧邻 `[` 或 `!` 不算标题。
/// 调用方传入已 `trim_start` 的行；`rows` / `blocks` / 增量扫描共用同一判定。
pub(crate) fn heading_hashes(t: &str) -> Option<u8> {
    let hashes = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) || t.len() <= hashes {
        return None;
    }
    let rest = &t[hashes..];
    if rest.starts_with('[') || rest.starts_with('!') {
        return None;
    }
    Some(hashes as u8)
}

/// 段落文本的行首/行尾修整：剥掉**尾部**空白，但**保留行首** ASCII 空格/Tab 与全角
/// 空格（U+3000）。
/// - 行首留白 = WY 行首按 Tab/空格插入的**可见缩进**（用户 P1：行首空白输入「没用」
///   的根因——此前这里把行首 ASCII 空白剥掉，源文本有空格、渲染却不回显 → 看着没插）。
/// - 本引擎不做 CommonMark 的「4 空格缩进代码块」：块分类只看行首符号
///   （`#`/`-`/`>`/围栏/表格，`parse_to_rows` 先 `line.trim_start()` 再分类），
///   行首空白不改变块语义，故放行可见也不会产生「意外代码块」。
/// - 全角空格（U+3000）保留 += EPUB 正文首行缩进「　　」（`str::trim` 视 U+3000 为
///   空白，此前特殊照顾，现在放行全部行首空白后语义自然覆盖）。
pub(crate) fn trim_paragraph(line: &str) -> &str {
    line.trim_end()
}

/// 一行源码 → 该行传给 [`inline_style_mapped`] 的**文本段**及其在行内的字节偏移。
///
/// 逐类型镜像 [`parse_to_rows`] 的段派生（EPUB 对齐指令剥离、标题剥 `#`、列表剥前缀、
/// 引述逐层剥 `>` 前缀、段落剥行尾空白），供底座 [`crate::markdown::doc`] 为统一行装配
/// 「渲染字节 → 源字节」编辑映射。非文本行（代码/表格/图片/分隔线/空行）返回 `None`。
pub fn text_segment(line: &str, kind: RowKind) -> Option<(usize, &str)> {
    // 顶层 `parse_to_rows` 在分类前就剥掉 `%%ALIGN:X%%`；偏移按原行计，需加回指令长度。
    let (_, after_dir) = strip_align_directive(line);
    let base = line.len() - after_dir.len();
    let line = after_dir;
    let lead = line.len() - line.trim_start().len();
    let t = &line[lead..];
    match kind {
        RowKind::Paragraph => {
            let seg = trim_paragraph(line);
            if seg.is_empty() {
                return None;
            }
            // 行首 blank 不再剥 → 渲染文本从源字节 base 起；byte_map 把渲染位置换算回源。
            Some((base, seg))
        }
        RowKind::Heading(_) => {
            let hashes = t.chars().take_while(|&c| c == '#').count();
            let body = &t[hashes..];
            let seg = body.trim_start();
            if seg.is_empty() {
                return None;
            }
            Some((
                base + lead + hashes + (body.len() - seg.len()),
                seg,
            ))
        }
        RowKind::Bullet => {
            let (_, content0) = list_prefix(t)?;
            // 列表项内容里也可能包裹对齐指令（`- %%ALIGN:LEFT%%内容`）。
            let (_, content) = strip_align_directive(content0);
            if content.is_empty() {
                return None;
            }
            let inner_dir = content0.len() - content.len();
            let off = base + lead + (content0.as_ptr() as usize - t.as_ptr() as usize) + inner_dir;
            Some((off, content))
        }
        RowKind::Quote => {
            // 镜像 `parse_quote_region` + `parse_rows_inside`：
            // 1) 剥 blockquote_prefix（可连续多级 `> > `，单级至多吞一个空格）；
            // 2) trim_start 得到 body；
            // 3) 剥 body 内对齐指令；
            // 4) 若仍有残留 `>`（如 `>  >` 双空格）按 residual 分支再剥一次；
            // 否则按段落分支（保留行首空白，仅去行尾）。
            let mut off = base;
            let mut s = line;
            if let Some(p) = blockquote_prefix(s) {
                off += p;
                s = &s[p..];
            }
            let ws = s.len() - s.trim_start().len();
            off += ws;
            s = &s[ws..];
            let (_, after_inner_dir) = strip_align_directive(s);
            let inner_dir = s.len() - after_inner_dir.len();
            off += inner_dir;
            s = after_inner_dir;
            let ws2 = s.len() - s.trim_start().len();
            let t2_off = off + ws2;
            let t2 = &s[ws2..];
            if t2.starts_with('>') {
                let after_gt = t2.trim_start_matches('>');
                let gt_len = t2.len() - after_gt.len();
                let rest_ws = after_gt.len() - after_gt.trim_start().len();
                let rest0 = after_gt.trim_start();
                let rest0_off = t2_off + gt_len + rest_ws;
                let (_, rest) = strip_align_directive(rest0);
                let rest_dir = rest0.len() - rest.len();
                if rest.is_empty() {
                    return None;
                }
                return Some((rest0_off + rest_dir, rest));
            }
            let seg = trim_paragraph(s);
            if seg.is_empty() {
                return None;
            }
            Some((off, seg))
        }
        _ => None,
    }
}

/// 围栏检测：行首（允许缩进）是否有 ≥3 个 ` 或 ~。
pub(crate) fn fence_len(t: &str) -> Option<(char, usize)> {
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|&ch| ch == c).count();
    if n < 3 {
        return None;
    }
    Some((c, n))
}

/// 围栏首行的语言标记（信息串）：` ```rust ` → "rust"，` ~~~python extra ` → "python"。
/// 剥掉围栏字符后取第一个空白分隔的词；词尾的标点（如 `rust,`）一并剥掉，
/// 只留语言本体（`#` / `+` / `-` 等属合法字符保留）；无标记返回 `None`（纯文本代码）。
fn fence_language(t: &str) -> Option<&str> {
    let rest = t.trim_start_matches(['`', '~']).trim();
    let lang = rest.split_whitespace().next().unwrap_or("");
    let lang = lang
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim()
        .trim_end_matches([',', ';', '.', ':', '!', '?']);
    if lang.is_empty() {
        None
    } else {
        Some(lang)
    }
}

pub(crate) fn is_rule(t: &str) -> bool {
    let s = t.trim_end();
    if s.len() < 3 {
        return false;
    }
    let c = s.chars().next().unwrap();
    if c != '-' && c != '*' && c != '_' {
        return false;
    }
    s.chars().all(|ch| ch == c || ch.is_whitespace())
}

/// 识别列表项前缀；命中返回（前缀文本，剩余内容）。
/// 任务列表 `- [ ]` / `- [x]` / `- [X]` 优先于普通 `- ` / `* ` / `+ `。
pub(crate) fn list_prefix(t: &str) -> Option<(SharedString, &str)> {
    for bullet in ["- ", "* ", "+ "] {
        for (mark, glyph) in [("[ ] ", "☐"), ("[x] ", "☑"), ("[X] ", "☑")] {
            let marker = format!("{bullet}{mark}");
            if let Some(rest) = t.strip_prefix(&marker) {
                return Some((glyph.into(), rest));
            }
        }
    }
    if let Some(rest) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        return Some(("•".into(), rest));
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..4).contains(&digits) {
        let after = &t[digits..];
        if let Some(rest) = after.strip_prefix(". ").or_else(|| after.strip_prefix(") ")) {
            return Some((format!("{}.", &t[..digits]).into(), rest));
        }
    }
    None
}

/// 按未转义的 `|` 拆表格行，`\|` / `\\` 先被解义，再 trim 每个单元格，
/// 并去掉首尾的空 cell（`| a | b |` → `["a", "b"]`）。
///
/// 单元格**边界**判定复用 `cells::split_unescaped_pipes`（与 live `table_cells`
/// 共用同一字节机制，见 `markdown::parity`）；本函数另做显示层清理（解义转义竖线）。
/// `pub(crate)` 供奇偶测试（`markdown::parity`）对照 live 侧的 `table_cells`。
pub(crate) fn split_table_cells(line: &str) -> Vec<SharedString> {
    let mut cells: Vec<String> = cells::split_unescaped_pipes(line)
        .map(unescape_table_cell)
        .collect();
    if cells.first().is_some_and(|s| s.trim().is_empty()) {
        cells.remove(0);
    }
    if cells.last().is_some_and(|s| s.trim().is_empty()) {
        cells.pop();
    }
    cells.into_iter().map(|s| s.trim().to_string().into()).collect()
}

/// 预览用单元格显示清理：`\|`→`|`、`\\`→`\`（其余 `\x` 原样保留）。
/// live 侧保留转义原样（源码逐字节、光标/IME 映射），差异见 `parity` #7。
fn unescape_table_cell(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.peek() {
                Some(&n @ ('|' | '\\')) => {
                    out.push(n);
                    it.next();
                }
                _ => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

/// [`unescape_table_cell`] 的映射变体：`map[k]` = 渲染字节 `out[k]` 对应的**源字节
/// （相对 `s` 起始）**；长度 = `out.len()+1`，末项哨兵 = `s.len()`。
/// `\|`→`|`、`\\`→`\`（2→1 字节）时按字面字符所在源位映射。
fn unescape_table_cell_mapped(s: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len() + 1);
    let mut cs = s.char_indices().peekable();
    while let Some((idx, c)) = cs.next() {
        if c == '\\' && matches!(cs.peek(), Some(&(_, '|' | '\\'))) {
            let (nidx, n) = *cs.peek().unwrap();
            for b in 0..n.len_utf8() {
                map.push(nidx + b);
            }
            out.push(n);
            cs.next();
            continue;
        }
        for b in 0..c.len_utf8() {
            map.push(idx + b);
        }
        out.push(c);
    }
    map.push(s.len());
    (out, map)
}

/// 按 [`split_table_cells`] **同一 pipeline**（拆未转义 `|` → 解义 → trim → 行内清理）
/// 拆分表格行，并附加每单元格的「渲染字节 → 源字节」映射与源区间，供 WYSIWYG 表格
/// 编辑换算（单元格内容可原地改，表格保持结构）。
///
/// 返回逐单元格 `(源字节区间, 渲染文本, 渲染字节→源字节映射)`：
/// - `源字节区间`相对**该行行首**（trim 掉空白后的内容，`src.end` 为哨兵能指到的尾）；
/// - 映射长度 = `渲染文本.len()+1`，末项哨兵 = `src.end`（相对行首）。
pub fn split_table_cells_mapped(
    line: &str,
) -> Vec<(Range<usize>, SharedString, Vec<usize>)> {
    let base = line.as_ptr() as usize;
    let mut segs: Vec<&str> = cells::split_unescaped_pipes(line).collect();
    if segs.first().is_some_and(|s| s.trim().is_empty()) {
        segs.remove(0);
    }
    if segs.last().is_some_and(|s| s.trim().is_empty()) {
        segs.pop();
    }
    let mut out = Vec::with_capacity(segs.len());
    for seg in segs {
        let raw_off = seg.as_ptr() as usize - base;
        let lead = seg.len() - seg.trim_start().len();
        let content = seg.trim();
        let (u_text, u_map) = unescape_table_cell_mapped(content);
        let t = u_text.trim_start();
        let lead_t = u_text.len() - t.len();
        let (render, _runs, i_map) = inline_style_mapped(t);
        let src_base = raw_off + lead;
        let src_end = raw_off + lead + content.len();
        // 末项哨兵固定 = 内容源尾（`\|`/行内记号不改变源的物理边界）。
        let map: Vec<usize> = i_map
            .iter()
            .map(|&j| src_base + u_map[lead_t + j])
            .collect();
        let mut map = map;
        if let Some(last) = map.last_mut() {
            *last = src_end;
        }
        out.push((src_base..src_end, render, map));
    }
    out
}

/// 分隔行每格必须是 `:?-+:?`（冒号 + 全短横），返回每列对齐；任一格不合规返回 None。
/// 复用共享唯一实现 `cells::parse_aligns`（与 live、IR 同源，见 parity）。
fn parse_delimiter(cells: &[SharedString]) -> Option<Vec<TableAlign>> {
    let strs: Vec<&str> = cells.iter().map(|s| s.as_ref()).collect();
    cells::parse_aligns(&strs).map(|a| {
        a.into_iter()
            .map(|al| match al {
                cells::CellAlign::Left => TableAlign::Left,
                cells::CellAlign::Center => TableAlign::Center,
                cells::CellAlign::Right => TableAlign::Right,
            })
            .collect()
    })
}

/// 尝试把 `lines[idx..]` 解析为一张 GFM 表格。
/// 判据：当前行是含 `|` 的表头，下一行是列数一致的分隔行；随后消费
/// 所有非空且含 `|` 的行作为数据行。返回（表格数据，共消费行数）。
pub(crate) fn try_parse_table(lines: &[&str], idx: usize) -> Option<(TableData, usize)> {
    let header_line = lines[idx].trim();
    if !header_line.contains('|') {
        return None;
    }
    let header = split_table_cells(header_line);
    if header.len() < 2 {
        return None;
    }
    let delim_line = lines.get(idx + 1)?.trim();
    let delim = split_table_cells(delim_line);
    if delim.len() != header.len() {
        return None;
    }
    let aligns = parse_delimiter(&delim)?;

    let ncols = header.len();
    let mut rows: Vec<Vec<SharedString>> = Vec::new();
    let mut j = idx + 2;
    while j < lines.len() {
        let l = lines[j].trim();
        if l.is_empty() || !l.contains('|') {
            break;
        }
        let mut cells = split_table_cells(l);
        cells.resize(ncols, SharedString::from(""));
        rows.push(cells);
        j += 1;
    }
    Some((
        TableData {
            header: header.iter().map(|c| inline_strip(c.as_ref())).collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(|c| inline_strip(c.as_ref())).collect())
                .collect(),
            aligns,
        },
        j - idx,
    ))
}

/// 只取行内清理后的文本（表格单元格不需要逐段样式）。
pub(crate) fn inline_strip(s: &str) -> SharedString {
    inline_style(s).0
}

/// `![alt](src)` 前缀识别核心（原 `markdown::image` 模块，并入 `parser` 减少零散文件；
/// 与 preview/wysiwyg 的识别语义由 `parity::image_construct_edges_are_documented` 钉死）。
pub struct ImgRef<'a> {
    /// alt（原样，未 trim）。
    pub alt: &'a str,
    /// src（已 trim）。
    pub src: &'a str,
    /// `)` 之后的尾部（未 trim）。
    pub tail: &'a str,
    /// `](` 中 `]` 相对 `![` 之后的偏移（供解析器精确复刻其「首个 `]`」历史规则）。
    pub close_alt_rel: usize,
}

/// 从行首解析 `![alt](src)`：要求 `![` 后第一个 **未被反斜杠转义** 的 `](` 成对、
/// `(` 后有**未被转义**的 `)`、src 非空。
/// 只做前缀匹配；整行 / `{width=N}` / 列表前缀等策略由各调用方决定。
/// 返回的 alt/src 保持**源码原样**（含转义反斜杠，供字节精确的编辑映射消费；
/// 显示/加载值另经 [`unescape_image_value`]）。
pub fn parse_ref(line: &str) -> Option<ImgRef<'_>> {
    let rest = line.strip_prefix("![")?;
    let b = rest.as_bytes();
    // alt 结束（`](` 的 `]`）：第一个未转义 `]` 且紧跟 `(`。`\]` 是字面 `]`（保存侧
    // `apply_*_image_edit` 对 alt 内 `]` 的转义做出，须跳过，否则 `![a\]b](c)` 被
    // 首 `]` 误切 → P1-8 往返不自洽）。
    let mut close_alt = None;
    let mut k = 0;
    while k + 1 < b.len() {
        if b[k] == b']' && b[k + 1] == b'(' && !is_backslash_escaped(b, k) {
            close_alt = Some(k);
            break;
        }
        k += 1;
    }
    let close_alt = close_alt?;
    let alt = &rest[..close_alt];
    let after = &rest[close_alt + 2..];
    // src 结束：第一个未被转义 `)`（`\)` 是字面 `)`，对应保存侧对 src 内 `(`/`)` 的
    // `\(`/`\)` 转义；否则 `a(b)` 会被首个 `)` 截断成 `a(b` → P1-8）。
    let ab = after.as_bytes();
    let close_src = (0..ab.len()).find(|&m| ab[m] == b')' && !is_backslash_escaped(ab, m))?;
    let src = after[..close_src].trim();
    let tail = &after[close_src + 1..];
    (!src.is_empty()).then_some(ImgRef {
        alt,
        src,
        tail,
        close_alt_rel: close_alt,
    })
}

/// 反解图片 alt/src 里的**保存侧转义**（`\]`/`\(`/`\)`/`\\`）为字面值——与
/// `apply_*_image_edit` 的转义对称，保证「保存 → 重解析」往返自洽（P1-8；图片
/// 卡片预填、引擎按 src 加载、重复保存不再二次转义都消费字面值）。其余 `\x`
/// 原样保留。
pub fn unescape_image_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.peek() {
                Some(&n @ ('\\' | ']' | '(' | ')')) => {
                    out.push(n);
                    it.next();
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 识别独立图片行 `![alt](src)`（可带尾部空白）。返回 (alt, src)：
/// **alt 保持源码原样**（供 `DocRow` 图片题注的 1:1 byte_map 编辑映射；字节精确，
/// 含转义反斜杠），**src 反解字面值**（供加载/显示/重复保存）。
/// 前缀识别复用共享核心 [`parse_ref`]，这里叠加「整行」策略：
/// `]` 后必须紧跟 `(`，且 `)` 后只能剩空白。
pub fn parse_image_line(t: &str) -> Option<(String, String)> {
    let r = parse_ref(t)?;
    // 历史语义：alt 由「第一个（未转义的）`]`」界定且必须紧跟 `(`。`parse_ref` 取的是
    // 第一处「未转义 `](`」；仅当有**未转义** `]` 出现在 `](` 之前时二者不同（如
    // `![a]b](c)`）→ 既有实现返回 None。转义的 `\]` 是字面 `]`，不计作 stray（P1-8）。
    let close_pos = 2 + r.close_alt_rel; // `](` 的 `]` 在 `t` 中的字节偏移
    let tb = t.as_bytes();
    let stray = (0..close_pos).any(|m| tb[m] == b']' && !is_backslash_escaped(tb, m));
    if stray {
        return None;
    }
    if !r.tail.trim().is_empty() {
        return None;
    }
    Some((
        r.alt.to_string(),
        unescape_image_value(r.src),
    ))
}

/// 引号区：从 `region`（首个元素是 `>` 开头行）收集连续 `>` 行成引号区，
/// 逐行用 [`blockquote_prefix`] 剥掉 `>` 前缀（含其后至多一个空格 + 前导空白），
/// 记录每行「正文起点」相对真实源行的字节偏移，然后交给 [`parse_rows_inside`]
/// 对区内内容递归子分类（表格/围栏/列表/标题/分隔线/图片；其余降级 [`RowKind::Quote`]）。
/// 返回（引号区内全部渲染行，消费的源码行数）。
fn parse_quote_region(region: &[&str], base: usize) -> (Vec<Row>, usize) {
    let mut j = 0;
    while j < region.len() {
        let raw = region[j].trim_end_matches('\r');
        // 与顶层 `parse_to_rows` 同一前置：先剥 EPUB 对齐指令，再判是否 `>` 引用行
        // （否则 `%%ALIGN:LEFT%%> q` 顶层进引用分支、此处在原始行上判 `>` 失败 →
        // 返回 consumed=0 → 调用方 `idx += consumed` 原地踏步死循环）。
        let (_, line) = strip_align_directive(raw);
        if !line.trim_start().starts_with('>') {
            break;
        }
        j += 1;
    }
    let mut body: Vec<&str> = Vec::with_capacity(j);
    let mut offs: Vec<usize> = Vec::with_capacity(j);
    // 围栏状态：引用内代码块只剥 `>` 前缀（blockquote_prefix 含至多一个分隔空格），
    // 保留代码行自身缩进，不能被 `trim_start` 吃掉（否则 `>     let x` 丢四空格）。
    let mut code_fence: Option<char> = None;
    for raw in &region[..j] {
        let raw = raw.trim_end_matches('\r');
        // 行首对齐指令剥掉后，其后所有偏移都需回加指令字节长（相对真实源行）。
        let (_, line) = strip_align_directive(raw);
        let dir_off = raw.len() - line.len();
        match blockquote_prefix(line) {
            Some(p) => {
                let body0 = &line[p..];
                if let Some(fc) = code_fence {
                    // 代码内容行/闭合围栏行：仅剥 `>` 前缀，保留内容缩进。
                    offs.push(dir_off + p);
                    body.push(body0);
                    if let Some((c, _)) = fence_len(body0.trim_start()) && c == fc {
                        code_fence = None;
                    }
                } else {
                    let b = body0.trim_start();
                    offs.push(dir_off + p + (body0.len() - b.len()));
                    body.push(b);
                    // 与 parse_rows_inside 相同顺序：先剥对齐指令，再判围栏开头。
                    let probe = strip_align_directive(b).1.trim_start();
                    if let Some((c, _)) = fence_len(probe) {
                        code_fence = Some(c);
                    }
                }
            }
            None => {
                offs.push(dir_off);
                body.push(line);
                if let Some(fc) = code_fence {
                    if let Some((c, _)) = fence_len(line.trim_start()) && c == fc {
                        code_fence = None;
                    }
                } else {
                    let probe = strip_align_directive(line).1.trim_start();
                    if let Some((c, _)) = fence_len(probe) {
                        code_fence = Some(c);
                    }
                }
            }
        }
    }
    parse_rows_inside(&body, &offs, base)
}

/// 解析引号区内容（剥过 `>` 前缀的 body 行），复用与顶层 [`parse_to_rows`]
/// **完全一致**的判定顺序（围栏/空行/标题/残留引述/列表/分隔线/图片/表格/段落），
/// 保证块边界与 [`super::blocks::classify_block`] 严格一致（窗口物化不变式）。
///
/// - 结构与顶层同名（`Table`/`Code`/`Bullet`/`Heading(n)`/`Rule`/`Image`），并携带
///   `quoted`：每个被覆盖内容行的 `>` 前缀源字节偏移（单行块 = 1 元素）。
/// - 非结构内容行（含空行）降级为 [`RowKind::Quote`]，保持引号灰带连续。
fn parse_rows_inside(body: &[&str], offs: &[usize], base: usize) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    let mut idx = 0usize;
    while idx < body.len() {
        let row_abs = base + idx;
        let (align, line) = strip_align_directive(body[idx]);
        let t = line.trim_start();
        // 栅栏开头：收集到同字符闭合行之间的所有行，折叠成一个 Code 渲染行
        if let Some((fc, _)) = fence_len(t) {
            let language = fence_language(t).map(|s| s.into());
            let mut code_lines = Vec::new();
            let mut content_offs = Vec::new();
            idx += 1;
            while idx < body.len() {
                let l = body[idx];
                if let Some((c, _)) = fence_len(l.trim_start())
                    && c == fc {
                    idx += 1;
                    break;
                }
                code_lines.push(SharedString::from(l));
                content_offs.push(offs[idx]);
                idx += 1;
            }
            let mut row = Row::code_block(code_lines, language).with_line(row_abs);
            row.quoted = Some(content_offs);
            rows.push(row);
            continue;
        }
        if t.is_empty() {
            rows.push(Row::new("", RowKind::Quote, Vec::new(), None).with_line(row_abs));
            idx += 1;
            continue;
        }
        // 标题：`#{1,6}` 后跟内容（排除 `#[...]` / `#!...`）
        if let Some(hashes) = heading_hashes(t) {
            let hashes = hashes as usize;
            let (raw, runs) = inline_style(t[hashes..].trim_start());
            let (text, runs, notes, note_defs) = extract_notes(raw, runs);
            let mut row = Row::new(
                text.as_ref(),
                RowKind::Heading(hashes as u8),
                runs,
                None,
            )
            .with_line(row_abs)
            .with_format(align, notes, note_defs);
            row.quoted = Some(vec![offs[idx]]);
            rows.push(row);
            idx += 1;
            continue;
        }
        // 残留 `>`（如 `>  >` 双空格剥后仍以 `>` 开头）：按单行引述处理，
        // 剥前缀口径与 `text_segment(Quote)` 一致（byte_map 对齐）。
        if t.starts_with('>') {
            let (content_align, rest) = strip_align_directive(t.trim_start_matches('>').trim_start());
            let align = content_align.or(align);
            let (raw, runs) = inline_style(rest);
            let (text, runs, notes, note_defs) = extract_notes(raw, runs);
            rows.push(
                Row::new(text.as_ref(), RowKind::Quote, runs, None)
                    .with_line(row_abs)
                    .with_format(align, notes, note_defs),
            );
            idx += 1;
            continue;
        }
        // 列表项：`- ` / `* ` / `+ ` / `1. ` / 任务列表
        if let Some((prefix, content)) = list_prefix(t) {
            let (content_align, content) = strip_align_directive(content);
            let align = content_align.or(align);
            let (raw, runs) = inline_style(content);
            let (text, runs, notes, note_defs) = extract_notes(raw, runs);
            let mut row = Row::new(
                text.as_ref(),
                RowKind::Bullet,
                runs,
                Some(prefix.clone()),
            )
            .with_line(row_abs)
            .with_format(align, notes, note_defs);
            row.quoted = Some(vec![offs[idx]]);
            rows.push(row);
            idx += 1;
            continue;
        }
        // 水平分隔线
        if is_rule(t) {
            let mut row = Row::new("", RowKind::Rule, Vec::new(), None).with_line(row_abs);
            row.quoted = Some(vec![offs[idx]]);
            rows.push(row);
            idx += 1;
            continue;
        }
        // 独立图片行：`![alt](src)` 整行占位
        if let Some((alt, src)) = parse_image_line(t) {
            let mut row = Row::new_image(&alt, &src).with_line(row_abs);
            row.quoted = Some(vec![offs[idx]]);
            rows.push(row);
            idx += 1;
            continue;
        }
        // 表格：当前行是表头、下一行是分隔行（结构块优先于表格，故放在最后判定）
        if let Some((table, consumed)) = try_parse_table(body, idx) {
            let content_offs: Vec<usize> = (idx..idx + consumed)
                .filter(|&k| k != idx + 1) // 跳过分隔行
                .map(|k| offs[k])
                .collect();
            let mut row = Row::with_table(table).with_line(row_abs);
            row.quoted = Some(content_offs);
            rows.push(row);
            idx += consumed;
            continue;
        }
        // 段落：引号区内降级为 Quote
        let (raw, runs) = inline_style(trim_paragraph(line));
        let (text, runs, notes, note_defs) = extract_notes(raw, runs);
        rows.push(
            Row::new(text.as_ref(), RowKind::Quote, runs, None)
                .with_line(row_abs)
                .with_format(align, notes, note_defs),
        );
        idx += 1;
    }
    (rows, idx)
}

/// 把 Markdown 源码解析成渲染行（每行一行，含行内清理）。
pub fn parse_to_rows(src: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let lines: Vec<&str> = src.split('\n').collect();
    let mut idx = 0;
    while idx < lines.len() {
        let row_start = idx;
        let line = lines[idx].trim_end_matches('\r');
        // EPUB 对齐指令（`%%ALIGN:X%%内容`）：同一行，剥掉后该行仍是普通块。
        let (align, line) = strip_align_directive(line);
        let t = line.trim_start();
        // 栅栏开头：收集到同字符闭合行之间的所有行，折叠成一个 Code 渲染行
        if let Some((fc, _)) = fence_len(t) {
            let mut code_lines = Vec::new();
            let language = fence_language(t).map(|s| s.into());
            idx += 1;
            while idx < lines.len() {
                let l = lines[idx].trim_end_matches('\r');
                if let Some((c, _)) = fence_len(l.trim_start())
                    && c == fc {
                        idx += 1;
                        break;
                    }
                code_lines.push(SharedString::from(l));
                idx += 1;
            }
            rows.push(Row::code_block(code_lines, language).with_line(row_start));
            continue;
        }
        if t.is_empty() {
            rows.push(Row::new("", RowKind::Blank, Vec::new(), None).with_line(row_start));
            idx += 1;
            continue;
        }
        // 标题：`#{1,6}` 后跟内容（排除 `#[...]` / `#!...`）
        if let Some(hashes) = heading_hashes(t) {
            let hashes = hashes as usize;
            let (raw, runs) = inline_style(t[hashes..].trim_start());
            let (text, runs, notes, note_defs) = extract_notes(raw, runs);
            rows.push(
                Row::new(
                    text.as_ref(),
                    RowKind::Heading(hashes as u8),
                    runs,
                    None,
                )
                .with_line(row_start)
                .with_format(align, notes, note_defs),
            );
            idx += 1;
            continue;
        }
        // 引述：`>` 开头——收集连续 `>` 行成引号区，剥前缀后对区内内容
        // 递归子分类（表格/围栏/列表/标题/分隔线/图片/段落），让块级结构在
        // 引用内也被解析（2026-11-13）。
        if t.starts_with('>') {
            let (sub_rows, consumed) = parse_quote_region(&lines[idx..], row_start);
            rows.extend(sub_rows);
            idx += consumed;
            continue;
        }
        // 列表项：`- ` / `* ` / `+ ` / `1. ` / 任务列表
        if let Some((prefix, content)) = list_prefix(t) {
            let (content_align, content) = strip_align_directive(content);
            let align = content_align.or(align);
            let (raw, runs) = inline_style(content);
            let (text, runs, notes, note_defs) = extract_notes(raw, runs);
            rows.push(
                Row::new(
                    text.as_ref(),
                    RowKind::Bullet,
                    runs,
                    Some(prefix.clone()),
                )
                .with_line(row_start)
                .with_format(align, notes, note_defs),
            );
            idx += 1;
            continue;
        }
        // 水平分隔线
        if is_rule(t) {
            rows.push(Row::new("", RowKind::Rule, Vec::new(), None).with_line(row_start));
            idx += 1;
            continue;
        }
        // 独立图片行：`![alt](src)` 整行占位
        if let Some((alt, src)) = parse_image_line(t) {
            rows.push(Row::new_image(&alt, &src).with_line(row_start));
            idx += 1;
            continue;
        }
        // 表格：当前行是表头、下一行是分隔行（结构块优先于表格，故放在最后判定）
        if let Some((table, consumed)) = try_parse_table(&lines, idx) {
            rows.push(Row::with_table(table).with_line(row_start));
            idx += consumed;
            continue;
        }
        let (raw, runs) = inline_style(trim_paragraph(line));
        let (text, runs, notes, note_defs) = extract_notes(raw, runs);
        rows.push(
            Row::new(text.as_ref(), RowKind::Paragraph, runs, None)
                .with_line(row_start)
                .with_format(align, notes, note_defs),
        );
        idx += 1;
    }
    rows
}