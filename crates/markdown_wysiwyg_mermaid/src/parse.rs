//! Mermaid 语法解析（纯函数，无窗口）：`.mermaid` 围栏源码 → flowchart [`MmGraph`] /
//! sequence [`MmSeq`] 语义模型。解析与布局、绘制解耦——`mermaid_card_height` 只用这里
//! 的纯结果（层数/行数），`mm_layout` 在 shape 期吃解析结果 + 文本测量。
//!
//! flowchart 语法覆盖：`graph/flowchart` 声明 + 方向、节点形状（`[]`/`{}`/`()`/`(())`/
//! `([ ])`/`[[ ]]`/`[( )]`/`{{ }}`/`> ]`/`[…]` 斜口变体/`((( )))`/`@{…}`）、边型与
//! 链式/并行、`%%` 注释、`subgraph … end`、`classDef/class/style`。sequence 覆盖：
//! `participant/actor … as …`、六种箭头（含 `+/-` 激活速记）、`activate/deactivate`、
//! `Note … of/over`、`loop/alt/else/opt/par … end`。

use super::{MmDirection, MmEdge, MmEdgeKind, MmGraph, MmNode, MmSeq, MmSeqArrow, MmSeqFragment, MmSeqFragmentKind, MmSeqMessage, MmSeqNote, MmSeqNotePos, MmSeqParticipant, MmSeqRow, MmShape, MmStyle, MmSubgraph};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

thread_local! {
    /// 真实解析调用计数（`mermaid_graph`/`mermaid_seq` 每次执行自增）：供缓存探针测试
    /// 证明「同一块 shape + 卡高只解析一次」（旧实现两遍解析会自增 2）。按线程隔离，
    /// 默认并行测试下各用例线程互不干扰；生产不读该计数。
    static PARSE_CALLS: Cell<u64> = const { Cell::new(0) };
}

fn bump_parse_calls() {
    PARSE_CALLS.with(|c| c.set(c.get().wrapping_add(1)));
}

/// 当前线程自上次复位以来的真实解析调用次数（解析计数探针，并行测试安全）。
pub fn parse_call_count() -> u64 {
    PARSE_CALLS.with(|c| c.get())
}

/// 复位当前线程的解析调用计数（测试用；同一用例线程内断言差值）。
pub fn reset_parse_call_count() {
    PARSE_CALLS.with(|c| c.set(0));
}

/// 一次解析的产物：按图类型只解析一遍，供卡高与布局多处复用。
#[derive(Clone, Debug)]
pub enum MermaidParsed {
    Flow(MmGraph),
    Seq(MmSeq),
    Empty,
}

/// 单一解析入口：图类型判定 + 实际解析合并为一次（缓存层据此避免重复 parse）。
pub fn parse_mermaid(source: &str) -> MermaidParsed {
    match diagram_kind(source) {
        MmDiagramKind::Seq => MermaidParsed::Seq(mermaid_seq(source)),
        MmDiagramKind::Empty => MermaidParsed::Empty,
        MmDiagramKind::Flow => MermaidParsed::Flow(mermaid_graph(source)),
    }
}

/// 解析安全上限：超长源码 / 超大节点数 / 超大边数 / 超大 subgraph 数或嵌套一律拒收为
/// `Empty`（安全降级），防 shape 期 UI 线程 OOM/卡死。
pub(crate) const MAX_MM_SOURCE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_MM_NODES: usize = 1000;
pub(crate) const MAX_MM_EDGES: usize = 4000;
pub(crate) const MAX_MM_SUBGRAPHS: usize = 64;
pub(crate) const MAX_MM_SUBGRAPH_DEPTH: usize = 16;

/// 图类型判定（首个非注释/空行）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MmDiagramKind {
    Flow,
    Seq,
    Empty,
}

/// 去掉 `%%` 注释（不含引号内的 `%%`）。
fn strip_comment(line: &str) -> &str {
    let mut in_q: Option<char> = None;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        let c = bytes[i] as char;
        if let Some(q) = in_q {
            if c == q {
                in_q = None;
            }
        } else if c == '"' || c == '\'' {
            in_q = Some(c);
        } else if c == '%' && bytes[i + 1] as char == '%' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

pub fn diagram_kind(source: &str) -> MmDiagramKind {
    for raw in source.lines() {
        let t = strip_comment(raw).trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("sequenceDiagram") {
            return MmDiagramKind::Seq;
        }
        return MmDiagramKind::Flow;
    }
    MmDiagramKind::Empty
}

/// 形状关键词（`@{}` 语法）。
fn shape_from_keyword(kw: &str) -> MmShape {
    match kw.to_ascii_lowercase().as_str() {
        "diamond" | "rhombus" => MmShape::Diamond,
        "round" | "rounded" => MmShape::Round,
        "stadium" => MmShape::Stadium,
        "circle" => MmShape::Circle,
        "doublecircle" => MmShape::DoubleCircle,
        "subroutine" => MmShape::Subroutine,
        "cylinder" | "database" => MmShape::Cylinder,
        "hexagon" => MmShape::Hexagon,
        "asymmetric" => MmShape::Asymmetric,
        "parallelogram" => MmShape::Parallelogram,
        "trapezoid" => MmShape::Trapezoid,
        _ => MmShape::Rect,
    }
}

/// 词内字节（用于避免把 `Don't` 这类撇号当引号起点）。
fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// 从 `bytes[start..]` 向后找未转义的 `target` 字节（`\x` 成对跳过）。
/// 用于引号/括号/管道围栏的“明确配对”前瞻：未配对的单个引号不开启围栏。
fn has_closing_unquoted(bytes: &[u8], start: usize, target: u8) -> bool {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == target {
            return true;
        }
        i += 1;
    }
    false
}

/// 从开符后的内容 `rest` 找**配对**的闭符字节偏移：深度感知（嵌套同类括号）+ 引号感知
/// （引号内闭符不算；引号内支持反斜杠转义；词内撇号不当引号；仅明确配对的引号才开启，
/// 未配对的 `A[5"]` / `A[中'x]` 中的引号按普通标签字符处理）。`open`/`close` 成对，
/// 进入时已消费外层开符（逻辑深度 1）——因此 `((…))`/`[[…]]`/`{{…}}` 取到的是紧邻
/// 外层开符那一对闭符中第一个字符的位置（切片得到完整内文）。
fn find_close(rest: &str, open: u8, close: u8) -> Option<usize> {
    let b = rest.as_bytes();
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if let Some(q) = quote {
            if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        let apostrophe_ok = i == 0 || !(is_word_byte(b[i - 1]) || b[i - 1] >= 0x80);
        if (c == b'"' || (c == b'\'' && apostrophe_ok))
            && has_closing_unquoted(b, i + 1, c)
        {
            quote = Some(c);
            i += 1;
            continue;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// 解析节点引用 `A[…]` / `A@{…}` / 裸 `A` → (id, 可选标签, 形状)。
fn mm_node(s: &str) -> (String, Option<String>, MmShape) {
    let s = s.trim();
    if s.is_empty() {
        return (String::new(), None, MmShape::Rect);
    }
    // `@{}` 通用形状语法：`A@{ shape: rect, label: "x" }`（可带尾随 `-->…`）。
    if let Some(oi) = s.find("@{") {
        let id = s[..oi].trim().to_string();
        let rest = &s[oi + 2..];
        let mut shp = MmShape::Rect;
        let mut lab: Option<String> = None;
        if let Some(inner) = find_braced(rest) {
            for part in inner.split(',') {
                let p = part.trim();
                if let Some(v) = p.strip_prefix("shape:") {
                    shp = shape_from_keyword(v.trim());
                } else if let Some(v) = p.strip_prefix("label:") {
                    lab = Some(clean_quoted(v.trim()).replace("\\\"", "\""));
                }
            }
        }
        return (id, lab, shp);
    }
    // 按**最早出现的形状开符**分派（同一位置组合开符优先）——标签内出现其它括号
    // （如 `A[Step (init]`）不得因固定形状优先级抢走真正的外层 `[`。
    let b = s.as_bytes();
    let finish = |pos: usize, open_len: usize, open_ch: u8, close_ch: u8, shp: MmShape| -> (String, Option<String>, MmShape) {
        let id = s[..pos].trim().to_string();
        let rest = &s[pos + open_len..];
        match find_close(rest, open_ch, close_ch) {
            Some(ci) => (id, Some(rest[..ci].trim().to_string()), shp),
            None => (id, None, shp),
        }
    };
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if !c.is_ascii() {
            i += 1;
            continue;
        }
        let starts = |pat: &str| b[i..].starts_with(pat.as_bytes());
        match c {
            b'(' => {
                // 双圆 `((( … )))` / 圆 `(( … ))` / 跑道 `([ … ])` / 圆角 `( … )`。
                if starts("(((") {
                    return finish(i, 3, b'(', b')', MmShape::DoubleCircle);
                }
                if starts("((") {
                    return finish(i, 2, b'(', b')', MmShape::Circle);
                }
                if starts("([") {
                    return finish(i, 2, b'[', b']', MmShape::Stadium);
                }
                return finish(i, 1, b'(', b')', MmShape::Round);
            }
            b'[' => {
                // 圆柱 `[( … )]` / 子程序 `[[ … ]]` / 方括号 `[ … ]`（含斜口变体）。
                if starts("[(") {
                    return finish(i, 2, b'(', b')', MmShape::Cylinder);
                }
                if starts("[[") {
                    return finish(i, 2, b'[', b']', MmShape::Subroutine);
                }
                let id = s[..i].trim().to_string();
                let rest = &s[i + 1..];
                return match find_close(rest, b'[', b']') {
                    Some(ci) => {
                        let (lab, shp) = bracket_labelled(&rest[..ci]);
                        (id, lab.map(str::to_string), shp)
                    }
                    None => (id, None, MmShape::Rect),
                };
            }
            b'{' => {
                // 六边形 `{{ … }}` / 菱形 `{ … }`。
                if starts("{{") {
                    return finish(i, 2, b'{', b'}', MmShape::Hexagon);
                }
                return finish(i, 1, b'{', b'}', MmShape::Diamond);
            }
            b'>' if i > 0 && !s[..i].contains(['[', '{', '(']) => {
                // 不对称旗形 `> … ]`（排除 `-->`/`==>`/`->>`：只认紧贴节点 id 的 `>`）。
                let id = s[..i].trim().to_string();
                let rest = &s[i + 1..];
                return match find_close(rest, b'[', b']') {
                    Some(ci) => (id, Some(rest[..ci].trim().to_string()), MmShape::Asymmetric),
                    None => (id, None, MmShape::Asymmetric),
                };
            }
            _ => {}
        }
        i += 1;
    }
    (s.to_string(), None, MmShape::Rect)
}

/// `[ … ]` 内文 → (可选标签, 形状)：按首尾斜杠形态区分矩形/平行四边形/梯形。
/// mermaid 映射：`[/…/]` 平行四边形；`[\…\]` 平行四边形（反）；`[/…\]` 梯形；
/// `[\…/]` 梯形（反）。
fn bracket_labelled(inner: &str) -> (Option<&str>, MmShape) {
    let s = inner.trim();
    let starts_slash = s.starts_with('/');
    let starts_back = s.starts_with('\\');
    let ends_slash = s.ends_with('/');
    let ends_back = s.ends_with('\\');
    let shp = match (starts_slash, starts_back, ends_slash, ends_back) {
        (true, _, true, _) => MmShape::Parallelogram,
        (_, true, _, true) => MmShape::ParallelogramAlt,
        (true, _, _, true) => MmShape::Trapezoid,
        (_, true, true, _) => MmShape::TrapezoidAlt,
        _ => MmShape::Rect,
    };
    if let Some(rest) = s.strip_prefix('/').or_else(|| s.strip_prefix('\\')) {
        // 字符安全去尾斜杠/反斜杠（`A[/é]` 等多字节标签不得按字节切片 panic）。
        let inner = rest
            .strip_suffix('/')
            .or_else(|| rest.strip_suffix('\\'))
            .unwrap_or(rest);
        return (Some(inner.trim()), shp);
    }
    (Some(s), shp)
}

/// 去首尾引号。
fn clean_quoted(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let b = s.as_bytes();
        if (b[0] == b'"' && b[s.len() - 1] == b'"') || (b[0] == b'\'' && b[s.len() - 1] == b'\'') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// 找第一个未闭合于引号内的 `}`，返回其前内容。
fn find_braced(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let mut in_q: Option<u8> = None;
    for (i, &c) in b.iter().enumerate() {
        if let Some(q) = in_q {
            if c == q {
                in_q = None;
            }
        } else if c == b'"' || c == b'\'' {
            in_q = Some(c);
        } else if c == b'}' {
            return Some(&s[..i]);
        }
    }
    None
}

/// 边型规格：(结束标记, 起始标记, 边型)。
const EDGE_SPECS: &[(&str, &str, MmEdgeKind)] = &[
    ("<==>", "<=", MmEdgeKind::BothThick),
    ("<-->", "<-", MmEdgeKind::BothArrow),
    ("==>", "==", MmEdgeKind::ThickArrow),
    ("===", "==", MmEdgeKind::ThickLine),
    ("-.->", "-.", MmEdgeKind::DottedArrow),
    ("-.-", "-.", MmEdgeKind::DottedLine),
    ("..>", "..", MmEdgeKind::DottedArrow),
    ("...", "..", MmEdgeKind::DottedLine),
    ("-->", "--", MmEdgeKind::Arrow),
    ("---", "--", MmEdgeKind::Line),
    ("--o", "--", MmEdgeKind::CircleEnd),
    ("--x", "--", MmEdgeKind::CrossEnd),
];

/// 围栏栈元素：节点标签的开闭符（含非对称 `>…]`）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FenceDelim {
    Paren,
    Square,
    Curly,
    Asym,
}

/// 管道围栏（`|…|`）是否在 `bytes[start..]` 内存在闭合管道符（反斜杠转义不算）。
fn has_closing_pipe(bytes: &[u8], start: usize) -> bool {
    has_closing_unquoted(bytes, start, b'|')
}

/// `s[..i]` 在跳过前导空白后是否只含单个 token（无内部空白）：用于判断 `>` 是否处于
/// 节点位置（`A>label]`）而非边标签中间（`A -- x>0 --> B`）。
fn in_node_token_position(s: &str, i: usize) -> bool {
    let prefix = s[..i].trim_start();
    !prefix.is_empty() && !prefix.bytes().any(|c| c.is_ascii_whitespace())
}

/// 统一的围栏扫描状态：括号栈（`()`/`[]`/`{}`/`>…]`）、引号（支持反斜杠转义、词内撇号
/// 不当引号）与配对管道（`|…|`）内的箭头/`&` 是标签文本而非分隔符；
/// `find_edge_op` / `rfind_start_outside_fence` / `split_amp` 共用。
#[derive(Default)]
struct FenceState {
    stack: Vec<FenceDelim>,
    pipe: bool,
    quote: Option<u8>,
    escaped: bool,
    prev: Option<u8>,
}

impl FenceState {
    fn is_outside(&self) -> bool {
        self.quote.is_none() && !self.pipe && self.stack.is_empty()
    }

    /// 闭符匹配：清掉其内侧未配对的同类/异类开符（如 `A[Step (init]` 的 `]` 同时清 `(`）。
    fn close_matching(&mut self, matches: impl Fn(FenceDelim) -> bool) {
        if let Some(pos) = self.stack.iter().rposition(|d| matches(*d)) {
            self.stack.truncate(pos);
        }
    }

    /// 消费 `s[i]` 一个字节（更新围栏状态与上一字节；转义只在引号/管道内生效）。
    fn advance(&mut self, s: &str, i: usize) {
        let c = s.as_bytes()[i];
        if self.escaped {
            self.escaped = false;
            self.prev = Some(c);
            return;
        }
        if let Some(q) = self.quote {
            if c == b'\\' {
                self.escaped = true;
            } else if c == q {
                self.quote = None;
            }
            self.prev = Some(c);
            return;
        }
        // 管道标签内只认结束管道符/转义，不解析内部括号/引号。
        if self.pipe {
            if c == b'\\' {
                self.escaped = true;
            } else if c == b'|' {
                self.pipe = false;
            }
            self.prev = Some(c);
            return;
        }
        let bytes = s.as_bytes();
        match c {
            b'"' if has_closing_unquoted(bytes, i + 1, b'"') => self.quote = Some(b'"'),
            b'\'' if !self.prev.is_some_and(|p| is_word_byte(p) || p >= 0x80)
                && has_closing_unquoted(bytes, i + 1, b'\'') =>
            {
                self.quote = Some(b'\'')
            }
            b'(' if has_closing_unquoted(bytes, i + 1, b')') => {
                self.stack.push(FenceDelim::Paren)
            }
            b'[' => self.stack.push(FenceDelim::Square),
            b'{' => self.stack.push(FenceDelim::Curly),
            b'>' if self.stack.is_empty()
                && self.prev.is_some_and(|p| is_word_byte(p) || p >= 0x80)
                && in_node_token_position(s, i)
                && has_closing_unquoted(bytes, i + 1, b']') =>
            {
                // 非对称旗形 `>…]` 起点：紧贴节点 id 且后方有配对 `]`
                //（排除 `-->`/`==>`/`->>` 与标签中间 `x>0` 的 `>`）。
                self.stack.push(FenceDelim::Asym);
            }
            b')' => self.close_matching(|d| d == FenceDelim::Paren),
            b']' => self.close_matching(|d| d == FenceDelim::Square || d == FenceDelim::Asym),
            b'}' => self.close_matching(|d| d == FenceDelim::Curly),
            b'|' if self.stack.is_empty()
                && !(i > 0 && bytes[i - 1] == b'\\')
                && has_closing_pipe(bytes, i + 1) =>
            {
                self.pipe = true;
            }
            _ => {}
        }
        self.prev = Some(c);
    }
}

/// 在 `s` 中找第一个**括号/引号/管道围栏外**的边结束标记，
/// 返回 (字节偏移, end, start, 边型)。围栏内的「长得像箭头」是标签/文本，不算分隔 op（C13）。
fn find_edge_op(s: &str) -> Option<(usize, &'static str, &'static str, MmEdgeKind)> {
    let b = s.as_bytes();
    let mut st = FenceState::default();
    let mut i = 0usize;
    while i < b.len() {
        if st.is_outside()
            && let Some((end, start, kind)) =
                EDGE_SPECS.iter().find(|(e, _, _)| b[i..].starts_with(e.as_bytes()))
        {
            return Some((i, end, start, *kind));
        }
        st.advance(s, i);
        i += 1;
    }
    None
}

/// 在 `s` 中找**括号/引号/管道围栏外**出现的 `marker` 的**最后一个**字节偏移（无则 None）。
/// 用于边标签起始标记定位 `A -- 文字 --> B`（`A[开始 --> 处理]` 这类围栏内的 `--` 不算，C13）。
fn rfind_start_outside_fence(s: &str, marker: &str) -> Option<usize> {
    let mb = marker.as_bytes();
    if mb.is_empty() {
        return None;
    }
    let b = s.as_bytes();
    let mut st = FenceState::default();
    let mut last: Option<usize> = None;
    let mut i = 0usize;
    while i < b.len() {
        if st.is_outside() && b[i..].starts_with(mb) {
            last = Some(i);
            for k in 0..mb.len().min(b.len() - i) {
                st.advance(s, i + k);
            }
            i += mb.len();
            continue;
        }
        st.advance(s, i);
        i += 1;
    }
    last
}

/// 从文本中找最早出现的边结束标记（围栏/引号内的不算，C13）。
fn earliest_op(s: &str) -> Option<(usize, &'static str, &'static str, MmEdgeKind)> {
    find_edge_op(s)
}

/// `rhs` 中 to 节点结束的位置（下一个围栏外边结束标记），无则到串尾。
fn split_to_node(rhs: &str) -> (&str, &str) {
    match find_edge_op(rhs) {
        Some((j, _, _, _)) => (&rhs[..j], &rhs[j..]),
        None => (rhs, ""),
    }
}

/// 按括号/引号/管道围栏外的 `&` 拆分：`A --> B & C --> D` → 两条链路。
fn split_amp(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut st = FenceState::default();
    let mut start = 0usize;
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'&' && st.is_outside() {
            parts.push(&s[start..i]);
            start = i + 1;
            st.advance(s, i);
            continue;
        }
        st.advance(s, i);
    }
    parts.push(&s[start..]);
    parts
}

/// 注册节点（去重；已有则仅当本次带**显式标签**才覆盖——裸引用不得覆盖 `B{判断}`），
/// 并把节点登记进当前所有打开的 subgraph。
fn register_node(
    nodes: &mut Vec<MmNode>,
    node_index: &mut HashMap<String, usize>,
    id: &str,
    lab: Option<String>,
    shp: MmShape,
    open_sub: &[usize],
    subgraphs: &mut [MmSubgraph],
    sub_members: &mut [HashSet<String>],
) {
    if id.is_empty() {
        return;
    }
    let explicit = lab.as_ref().map(|l| !l.trim().is_empty()).unwrap_or(false);
    if let Some(&idx) = node_index.get(id) {
        let n = &mut nodes[idx];
        if explicit {
            n.label = lab.unwrap();
            n.shape = shp;
        }
    } else {
        let label = if explicit { lab.unwrap() } else { id.to_string() };
        node_index.insert(id.to_string(), nodes.len());
        nodes.push(MmNode { id: id.to_string(), label, shape: shp });
    }
    for &si in open_sub {
        if let Some(members) = sub_members.get_mut(si)
            && !members.contains(id)
        {
            members.insert(id.to_string());
            if let Some(sg) = subgraphs.get_mut(si) {
                sg.nodes.push(id.to_string());
            }
        }
    }
}

/// 解析单个链路（可能链式），把端点节点与边都产出。
/// 返回该链**第一条边的起点 id**（用于 `&` 裸节点段续接同一 source：`X --> Y & Z` = X→Y、X→Z）。
fn parse_single_chain(
    chunk: &str,
    edges: &mut Vec<MmEdge>,
    nodes: &mut Vec<MmNode>,
    node_index: &mut HashMap<String, usize>,
    open_sub: &[usize],
    subgraphs: &mut [MmSubgraph],
    sub_members: &mut [HashSet<String>],
) -> Option<String> {
    let mut s: &str = chunk.trim();
    if s.is_empty() {
        return None;
    }
    let mut first_from: Option<String> = None;
    let mut prev: Option<(String, Option<String>, MmShape)> = None;
    while let Some((i, end, start, kind)) = earliest_op(s) {
        if i == 0 {
            // 链式续接：上一 to 节点作为本段 from。
            let p = match prev.take() {
                Some(p) => p,
                None => break,
            };
            let mut rhs_raw = &s[end.len()..];
            let mut pipe = None;
            if let Some(r) = rhs_raw.strip_prefix('|')
                && let Some(cj) = r.find('|') {
                    pipe = Some(r[..cj].trim().to_string());
                    rhs_raw = &r[cj + 1..];
                }
            let (to_part, rest) = split_to_node(rhs_raw);
            let b = mm_node(to_part);
            if b.0.is_empty() {
                break;
            }
            let (bid, blab, bshp) = b;
            register_node(nodes, node_index, &p.0, p.1, p.2, open_sub, subgraphs, sub_members);
            register_node(nodes, node_index, &bid, blab, bshp, open_sub, subgraphs, sub_members);
            edges.push(MmEdge { from: p.0.clone(), to: bid.clone(), kind, label: pipe });
            prev = Some((bid, None, bshp));
            s = rest;
            continue;
        }
        let lhs_all = &s[..i];
        let mut rhs_raw = &s[i + end.len()..];
        let (lhs, label_at) = match lhs_all.strip_suffix(start) {
            Some(x) => (x.trim(), None),
            None => match rfind_start_outside_fence(lhs_all, start) {
                Some(k) => (lhs_all[..k].trim(), Some(lhs_all[k + start.len()..].trim().to_string())),
                None => (lhs_all.trim(), None),
            },
        };
        if lhs.is_empty() {
            break;
        }
        let mut pipe = None;
        if let Some(r) = rhs_raw.strip_prefix('|')
            && let Some(cj) = r.find('|') {
                pipe = Some(r[..cj].trim().to_string());
                rhs_raw = &r[cj + 1..];
            }
        let (to_part, rest) = split_to_node(rhs_raw);
        let a = mm_node(lhs);
        let b = mm_node(to_part);
        if a.0.is_empty() || b.0.is_empty() {
            break;
        }
        let (aid, alab, ashp) = a;
        let (bid, blab, bshp) = b;
        register_node(nodes, node_index, &aid, alab, ashp, open_sub, subgraphs, sub_members);
        register_node(nodes, node_index, &bid, blab, bshp, open_sub, subgraphs, sub_members);
        let label = label_at.or(pipe);
        edges.push(MmEdge { from: aid.clone(), to: bid.clone(), kind, label });
        if first_from.is_none() {
            first_from = Some(aid.clone());
        }
        prev = Some((bid, None, bshp));
        s = rest;
    }
    first_from
}

/// 解析 `fill:#hex,stroke:#hex,stroke-width:Npx` → MmStyle。
fn parse_decl_style(rest: &str) -> MmStyle {
    let mut st = MmStyle::default();
    for part in rest.split(',') {
        let p = part.trim();
        if let Some(v) = p.strip_prefix("fill:") {
            st.fill = parse_hex_color(v);
        } else if let Some(v) = p.strip_prefix("stroke-width:") {
            let num: String = v.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
            st.stroke_width = num.parse::<f32>().ok();
        } else if let Some(v) = p.strip_prefix("stroke:") {
            st.stroke = parse_hex_color(v);
        }
    }
    st
}

/// `fill` / `stroke` 值（`#9f6`、`#99ff66`）→ 0xRRGGBB。
fn parse_hex_color(v: &str) -> Option<u32> {
    let v = v.trim().trim_start_matches('#');
    let digits: String = v.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    match digits.len() {
        3 => {
            let r = u32::from_str_radix(&digits[0..1], 16).ok()?;
            let g = u32::from_str_radix(&digits[1..2], 16).ok()?;
            let b = u32::from_str_radix(&digits[2..3], 16).ok()?;
            Some((r << 20) | (r << 16) | (g << 12) | (g << 8) | (b << 4) | b)
        }
        6 => u32::from_str_radix(&digits, 16).ok(),
        _ => None,
    }
}

/// 解析 `graph`/`flowchart` 头部的方向。
fn parse_direction(t: &str) -> MmDirection {
    let lc = t.to_ascii_lowercase();
    if lc.contains("lr") {
        MmDirection::LR
    } else if lc.contains("rl") {
        MmDirection::RL
    } else if lc.contains("bt") {
        MmDirection::BT
    } else {
        MmDirection::TB
    }
}

/// 解析 flowchart 源码 → [`MmGraph`]。
pub fn mermaid_graph(source: &str) -> MmGraph {
    bump_parse_calls();
    if source.len() > MAX_MM_SOURCE_BYTES {
        return MmGraph::default();
    }
    let mut nodes: Vec<MmNode> = Vec::new();
    let mut node_index: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<MmEdge> = Vec::new();
    let mut subgraphs: Vec<MmSubgraph> = Vec::new();
    let mut sub_members: Vec<HashSet<String>> = Vec::new();
    let mut class_defs: HashMap<String, MmStyle> = HashMap::new();
    let mut class_assign: Vec<(Vec<String>, String)> = Vec::new();
    let mut node_style: HashMap<String, MmStyle> = HashMap::new();
    let mut direction = MmDirection::TB;
    let mut open_sub: Vec<usize> = Vec::new();

    for raw in source.lines() {
        if nodes.len() > MAX_MM_NODES || edges.len() > MAX_MM_EDGES {
            return MmGraph::default();
        }
        let t = strip_comment(raw).trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("graph ") || t.starts_with("flowchart ") {
            let rest = t
                .strip_prefix("graph ")
                .or_else(|| t.strip_prefix("flowchart "))
                .unwrap_or("");
            direction = parse_direction(rest);
            continue;
        }
        if t.starts_with("sequenceDiagram") {
            continue;
        }
        if let Some(rest) = t.strip_prefix("subgraph ") {
            if subgraphs.len() >= MAX_MM_SUBGRAPHS || open_sub.len() >= MAX_MM_SUBGRAPH_DEPTH {
                return MmGraph::default();
            }
            parse_subgraph_open(rest.trim(), &mut subgraphs, &mut sub_members, &mut open_sub);
            continue;
        }
        if t == "end" && !open_sub.is_empty() {
            open_sub.pop();
            continue;
        }
        if let Some(rest) = t.strip_prefix("classDef ") {
            let mut it = rest.splitn(2, char::is_whitespace);
            let name = it.next().unwrap_or("").trim().to_string();
            let body = it.next().unwrap_or("").trim().to_string();
            if !name.is_empty() {
                class_defs.insert(name, parse_decl_style(&body));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("class ") {
            let (ids, cls) = match rest.split_once(char::is_whitespace) {
                Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
                None => (String::new(), String::new()),
            };
            let ids: Vec<String> = ids.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            if !ids.is_empty() && !cls.is_empty() {
                class_assign.push((ids, cls));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("style ") {
            let (id, body) = match rest.split_once(char::is_whitespace) {
                Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
                None => (rest.trim().to_string(), String::new()),
            };
            if !id.is_empty() {
                node_style.insert(id, parse_decl_style(&body));
            }
            continue;
        }
        if t.starts_with("title ") {
            continue;
        }
        // 边（链式/并行）。`&` 后的**裸节点段**（无边操作符）续接前一条边的起点——
        // `X --> Y & Z` 语义 = X→Y 与 X→Z；整段均为完整边（`A --> B & C --> D`）则各成边。
        if earliest_op(t).is_some() {
            let mut pending_source: Option<String> = None;
            for chunk in split_amp(t) {
                match parse_single_chain(chunk, &mut edges, &mut nodes, &mut node_index, &open_sub, &mut subgraphs, &mut sub_members) {
                    Some(from) => pending_source = Some(from),
                    None => {
                        // 裸节点段：接 pending source。
                        let (id, lab, shp) = mm_node(chunk);
                        if id.is_empty() {
                            continue;
                        }
                        if let Some(src) = &pending_source {
                            register_node(&mut nodes, &mut node_index, src, None, MmShape::Rect, &open_sub, &mut subgraphs, &mut sub_members);
                            register_node(&mut nodes, &mut node_index, &id, lab, shp, &open_sub, &mut subgraphs, &mut sub_members);
                            edges.push(MmEdge { from: src.clone(), to: id.clone(), kind: MmEdgeKind::Arrow, label: None });
                        } else {
                            register_node(&mut nodes, &mut node_index, &id, lab, shp, &open_sub, &mut subgraphs, &mut sub_members);
                        }
                    }
                }
            }
            continue;
        }
        // 独立节点定义。
        let (id, lab, shp) = mm_node(t);
        if !id.is_empty() {
            register_node(&mut nodes, &mut node_index, &id, lab, shp, &open_sub, &mut subgraphs, &mut sub_members);
        }
    }
    if nodes.len() > MAX_MM_NODES || edges.len() > MAX_MM_EDGES {
        return MmGraph::default();
    }
    // 解析每节点最终样式：`class`（后到优先）→ `style <id>` 覆盖。
    let mut styles: HashMap<String, MmStyle> = HashMap::new();
    for n in &nodes {
        let mut st = MmStyle::default();
        for (ids, cls) in &class_assign {
            if ids.iter().any(|x| x == &n.id)
                && let Some(c) = class_defs.get(cls) {
                    st = *c;
                }
        }
        if let Some(ov) = node_style.get(&n.id) {
            st.merge(*ov);
        }
        if st.fill.is_some() || st.stroke.is_some() || st.stroke_width.is_some() {
            styles.insert(n.id.clone(), st);
        }
    }
    MmGraph { direction, nodes, edges, subgraphs, styles }
}

/// 解析 `subgraph id[Title]` / `subgraph id Title` / `subgraph Title` 开行。
fn parse_subgraph_open(
    rest: &str,
    subgraphs: &mut Vec<MmSubgraph>,
    sub_members: &mut Vec<HashSet<String>>,
    open_sub: &mut Vec<usize>,
) {
    let rest = rest.trim();
    let (id, title) = if let Some(oi) = rest.find('[') {
        let id = rest[..oi].trim().to_string();
        let title = rest[oi + 1..].trim_end_matches(']').trim().to_string();
        (if id.is_empty() { title.clone() } else { id }, title)
    } else {
        let mut it = rest.splitn(2, char::is_whitespace);
        let first = it.next().unwrap_or("").trim().to_string();
        let second = it.next().unwrap_or("").trim().to_string();
        if second.is_empty() {
            (first.clone(), first)
        } else {
            (first, second)
        }
    };
    if id.is_empty() {
        return;
    }
    let depth = open_sub.len();
    open_sub.push(subgraphs.len());
    sub_members.push(HashSet::new());
    subgraphs.push(MmSubgraph { id, title, depth, nodes: Vec::new() });
}

// ---------------------------------------------------------------------------
// 序列图解析
// ---------------------------------------------------------------------------

/// 消息箭头（长先）：返回 (最早出现处索引, 箭头, 该箭头字符长度)。
/// 取**出现位置最早**的箭头（同一位置按表序取长先）；`:` 冒号后消息文本里更晚出现的
/// `-->` 等不会被当成消息箭头（C13）。
fn parse_seq_arrow(t: &str) -> Option<(usize, MmSeqArrow, usize)> {
    let pats = [
        ("-->>", MmSeqArrow::Dotted),
        ("-->", MmSeqArrow::DottedOpen),
        ("->>", MmSeqArrow::Solid),
        ("--x", MmSeqArrow::DottedCross),
        ("--)", MmSeqArrow::DottedOpen),
        ("-x", MmSeqArrow::SolidCross),
        ("->", MmSeqArrow::SolidOpen),
        ("-)", MmSeqArrow::SolidOpen),
    ];
    let mut best: Option<(usize, MmSeqArrow, usize)> = None;
    for (pat, arrow) in pats {
        if let Some(i) = t.find(pat)
            && best.is_none_or(|(bi, _, _)| i < bi) {
                best = Some((i, arrow, pat.len()));
            }
    }
    best
}

/// 关键字词边界：`t` 以 `kw` 开头且其后为空白或串尾才剥离（防 `elsewhere` 被 `else` 吞）。
fn strip_keyword<'a>(t: &'a str, kw: &str) -> Option<&'a str> {
    let rest = t.strip_prefix(kw)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

/// 解析 `participant/actor` 行 → (id, 显式别名, is_actor)；裸声明的别名为 `None`。
fn parse_seq_participant(body: &str, is_actor: bool) -> Option<(String, Option<String>, bool)> {
    let body = body.trim();
    if let Some((a, b)) = body.split_once(char::is_whitespace) {
        let b = b.trim();
        // 仅认 `as` 关键字词边界：`asset`/`asana` 等 id/标签不得被 `as` 前缀吞掉。
        if let Some(rest) = strip_keyword(b, "as") {
            let label = rest.trim().to_string();
            let id = a.trim().to_string();
            let label = if label.is_empty() { None } else { Some(label) };
            return Some((id, label, is_actor));
        }
    }
    let id = body.split_whitespace().next().unwrap_or("").to_string();
    Some((id, None, is_actor))
}

/// 参与者（隐式声明按首见顺序补入；显式声明后到可更新已有 id 的标签/actor 标志）。
/// `declared` 区分显式 participant/actor 声明与消息/Note 里的隐式引用：隐式引用不得
/// 覆盖既有标签，也不得把 actor 降回 participant。
fn ensure_participant(
    participants: &mut Vec<MmSeqParticipant>,
    participant_index: &mut HashMap<String, usize>,
    id: &str,
    label: Option<String>,
    is_actor: bool,
    declared: bool,
) {
    if id.is_empty() {
        return;
    }
    if let Some(&idx) = participant_index.get(id) {
        let p = &mut participants[idx];
        if let Some(l) = label {
            p.label = l;
        }
        if declared {
            p.is_actor = is_actor;
        }
        return;
    }
    let label = label.unwrap_or_else(|| id.to_string());
    participant_index.insert(id.to_string(), participants.len());
    participants.push(MmSeqParticipant { id: id.to_string(), label, is_actor });
}

/// 解析序列图源码 → [`MmSeq`]。
pub fn mermaid_seq(source: &str) -> MmSeq {
    bump_parse_calls();
    if source.len() > MAX_MM_SOURCE_BYTES {
        return MmSeq { participants: Vec::new(), messages: Vec::new(), notes: Vec::new(), fragments: Vec::new(), rows: Vec::new() };
    }
    let mut participants: Vec<MmSeqParticipant> = Vec::new();
    let mut participant_index: HashMap<String, usize> = HashMap::new();
    let mut messages: Vec<MmSeqMessage> = Vec::new();
    let mut notes: Vec<MmSeqNote> = Vec::new();
    let mut fragments: Vec<MmSeqFragment> = Vec::new();
    let mut rows: Vec<MmSeqRow> = Vec::new();
    let mut frag_stack: Vec<usize> = Vec::new();

    for raw in source.lines() {
        let t = strip_comment(raw).trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("sequenceDiagram") {
            continue;
        }
        if let Some(rest) = t.strip_prefix("participant ") {
            if let Some((id, label, is_actor)) = parse_seq_participant(rest, false) {
                ensure_participant(&mut participants, &mut participant_index, &id, label, is_actor, true);
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("actor ") {
            if let Some((id, label, is_actor)) = parse_seq_participant(rest, true) {
                ensure_participant(&mut participants, &mut participant_index, &id, label, is_actor, true);
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("activate ") {
            let id = rest.trim().to_string();
            if !id.is_empty() {
                ensure_participant(&mut participants, &mut participant_index, &id, None, false, false);
                rows.push(MmSeqRow::Activate(id));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("deactivate ") {
            let id = rest.trim().to_string();
            if !id.is_empty() {
                rows.push(MmSeqRow::Deactivate(id));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("Note ") {
            parse_seq_note(rest.trim(), &mut participants, &mut participant_index, &mut notes, &mut rows);
            continue;
        }
        // 片段。
        if let Some(rest) = t.strip_prefix("loop ") {
            open_fragment(&mut fragments, &mut frag_stack, &mut rows, MmSeqFragmentKind::Loop, rest.trim());
            continue;
        }
        if let Some(rest) = t.strip_prefix("alt ") {
            open_fragment(&mut fragments, &mut frag_stack, &mut rows, MmSeqFragmentKind::Alt, rest.trim());
            continue;
        }
        if let Some(rest) = t.strip_prefix("opt ") {
            open_fragment(&mut fragments, &mut frag_stack, &mut rows, MmSeqFragmentKind::Opt, rest.trim());
            continue;
        }
        if let Some(rest) = t.strip_prefix("par ") {
            open_fragment(&mut fragments, &mut frag_stack, &mut rows, MmSeqFragmentKind::Par, rest.trim());
            continue;
        }
        if let Some(stripped) = strip_keyword(t, "else") {
            if let Some(&fi) = frag_stack.last()
                && let Some(f) = fragments.get_mut(fi) {
                    let title = stripped.trim();
                    let title = if title.is_empty() { None } else { Some(title.to_string()) };
                    f.else_titles.push(title.clone());
                    rows.push(MmSeqRow::FragElse(title));
                }
            continue;
        }
        if t == "end" {
            if let Some(fi) = frag_stack.pop() {
                rows.push(MmSeqRow::FragClose(fi));
            }
            continue;
        }
        // 消息。
        if let Some((i, arrow, marker_len)) = parse_seq_arrow(t) {
            let lhs = t[..i].trim();
            let rhs = t[i + marker_len..].trim();
            // 激活速记 `+B` / `-B` 在 to 上。
            let from = lhs.trim_end_matches('(').trim_end_matches(')').trim().to_string();
            let (to, act) = if let Some(r) = rhs.strip_prefix('+') {
                (r.trim().to_string(), 1i8)
            } else if let Some(r) = rhs.strip_prefix('-') {
                (r.trim().to_string(), -1i8)
            } else {
                (rhs.to_string(), 0i8)
            };
            let (to, text) = match to.split_once(':') {
                Some((tp, tx)) => (tp.trim().to_string(), tx.trim().to_string()),
                None => (to.clone(), String::new()),
            };
            if from.is_empty() || to.is_empty() {
                continue;
            }
            ensure_participant(&mut participants, &mut participant_index, &from, None, false, false);
            ensure_participant(&mut participants, &mut participant_index, &to, None, false, false);
            messages.push(MmSeqMessage { from, to, arrow, text, act });
            rows.push(MmSeqRow::Message(messages.len() - 1));
            continue;
        }
        // 其它（autonumber 等）忽略。
    }
    MmSeq { participants, messages, notes, fragments, rows }
}

/// 片段开行。
fn open_fragment(
    fragments: &mut Vec<MmSeqFragment>,
    frag_stack: &mut Vec<usize>,
    rows: &mut Vec<MmSeqRow>,
    kind: MmSeqFragmentKind,
    title: &str,
) {
    fragments.push(MmSeqFragment { kind, title: title.to_string(), else_titles: Vec::new() });
    let fi = fragments.len() - 1;
    frag_stack.push(fi);
    rows.push(MmSeqRow::FragOpen(fi));
}

/// `Note [right of|left of|over] A[,B]: text`。
fn parse_seq_note(
    rest: &str,
    participants: &mut Vec<MmSeqParticipant>,
    participant_index: &mut HashMap<String, usize>,
    notes: &mut Vec<MmSeqNote>,
    rows: &mut Vec<MmSeqRow>,
) {
    let (pos, a, b, raw_text) = if let Some(r) = rest.strip_prefix("right of ") {
        (MmSeqNotePos::Right, r.trim().to_string(), None, String::new())
    } else if let Some(r) = rest.strip_prefix("left of ") {
        (MmSeqNotePos::Left, r.trim().to_string(), None, String::new())
    } else if let Some(r) = rest.strip_prefix("over ") {
        let (ab, tx) = match r.split_once(':') {
            Some((ab, tx)) => (ab, tx),
            None => (r, ""),
        };
        if let Some(c) = ab.find(',') {
            (MmSeqNotePos::Over, ab[..c].trim().to_string(), Some(ab[c + 1..].trim().to_string()), tx.to_string())
        } else {
            (MmSeqNotePos::Over, ab.trim().to_string(), None, tx.to_string())
        }
    } else {
        return;
    };
    let (a, text) = if raw_text.is_empty() {
        match a.split_once(':') {
            Some((aa, tx)) => (aa.trim().to_string(), tx.trim().to_string()),
            None => (a, String::new()),
        }
    } else {
        (a, raw_text.trim().to_string())
    };
    if a.is_empty() {
        return;
    }
    ensure_participant(participants, participant_index, &a, None, false, false);
    if let Some(bb) = &b {
        ensure_participant(participants, participant_index, bb, None, false, false);
    }
    notes.push(MmSeqNote { pos, a, b, text });
    rows.push(MmSeqRow::Note(notes.len() - 1));
}
