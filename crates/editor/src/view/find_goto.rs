//! 编辑区内查找（Ctrl+F / F3）与跳转行（Ctrl+G）。find/goto 卡片的输入框接线、
//! 防抖、匹配/导航、按钮悬停提示状态（`FindBtn` / `FindTipState`）与测试探针。
//! 状态机本体在 `crate::editor::find` / `crate::editor::goto`，本层只做接线。

use std::{cell::Cell, ops::Range, rc::Rc, time::Duration};

use gpui::{AppContext, Bounds, Context, HighlightStyle, Pixels, Window};

use crate::editor::find::{
    FindLandIntent, find_current_for_selection, map_offset_through_replacements, move_after,
    prev_before, seed_query_from_selection,
};
use crate::editor::undo::EditIntent;

use super::document::is_bracket_byte;
use super::{CodeEditor, EditorEvent};

/// 把替换前的选区两端经「旧匹配区间 + 替换串字节长」映射到替换后新文坐标
/// （方向保持：anchor/head 分别映射；复用 F1a [`map_offset_through_replacements`]）。
/// 只取 `start < max(anchor, head)` 的匹配即可：`offset <= range.start` 时映射与
/// 前缀增量恒等，`take_while` 避免大档全量分配替换元组表（matches 升序且非重叠）。
pub(super) fn map_replace_selection(
    matches: &[Range<usize>],
    repl_len: usize,
    selection: crate::editor::Selection,
) -> (usize, usize) {
    let bound = selection.anchor.max(selection.head);
    let replacements: Vec<(Range<usize>, usize)> = matches
        .iter()
        .take_while(|m| m.start < bound)
        .map(|m| (m.clone(), repl_len))
        .collect();
    (
        map_offset_through_replacements(&replacements, selection.anchor),
        map_offset_through_replacements(&replacements, selection.head),
    )
}

/// 均匀替换（全部命中都替换为 `repl_len` 字节）下把旧坐标偏移映射到新文坐标：
/// 与 [`map_offset_through_replacements`] 逐位等价，但零分配且只扫到偏移所在匹配为止
/// （大档 240k 命中的提交路径不在主线程分配替换元组表）。
fn map_offset_through_uniform_replacements(
    matches: &[Range<usize>],
    repl_len: usize,
    offset: usize,
) -> usize {
    let mut delta: isize = 0;
    for m in matches {
        if offset < m.start {
            break;
        }
        if offset < m.end {
            let rel = (offset - m.start).min(repl_len);
            return (m.start as isize + delta) as usize + rel;
        }
        delta += repl_len as isize - m.len() as isize;
    }
    (offset as isize + delta) as usize
}

/// 替换前捕获的视口顶**内容锚**：逻辑行行首字节偏移 + 行内段序号 + 段内像素偏移。
/// 替换（尤其 wrap/折叠/行数变化）会让旧像素坐标指向另一逻辑行，故不用旧 px，而在
/// fold/wrap 同步完成后按「经 replacement 映射的新字节偏移 → 新逻辑行」经 B1 的
/// [`CodeEditor::anchor_top_logical_after_fold`] 按新表恢复（大档 FastIdentity 段表
/// 重置为 1 段/行后亦正确）。
pub(super) struct ReplaceTopAnchor {
    top_offset: usize,
    seg_i: usize,
    off_px: f32,
}

impl CodeEditor {
    /// 替换前捕获视口顶内容锚（替换前 fold/wrap 表下的顶逻辑行行首 + 段锚）。
    pub(super) fn capture_replace_top_anchor(&self) -> ReplaceTopAnchor {
        let (top_logical, seg_i, off_px) = self.capture_top_logical();
        let line = top_logical.min(self.row_count.saturating_sub(1));
        ReplaceTopAnchor {
            top_offset: self.buffer.line_start(line),
            seg_i,
            off_px,
        }
    }

    /// 替换后按新 fold/wrap 表恢复视口顶内容锚：顶行行首偏移经本次替换（旧匹配区间 +
    /// 替换串长度）映射到新文坐标 → 新逻辑行 → 经 B1 锚点 helper 换算新视觉/段坐标。
    /// 顶行落在被替换区间内时映射夹到替换起点（合理夹取）；改行数/展开折叠后仍锚同一
    /// 内容行，而非旧 px 指向另一行。
    pub(super) fn restore_replace_top_anchor(
        &mut self,
        anchor: ReplaceTopAnchor,
        matches: &[Range<usize>],
        repl_len: usize,
    ) {
        let new_offset =
            map_offset_through_uniform_replacements(matches, repl_len, anchor.top_offset);
        let new_line = self.buffer.line_of_offset(new_offset.min(self.buffer.len()));
        let top_logical = new_line.min(self.row_count.saturating_sub(1));
        self.anchor_top_logical_after_fold(top_logical, anchor.seg_i, anchor.off_px);
    }
}

/// 把 rope 的一段切片文本 push 进目标 String（单 chunk 借用零拷贝；跨 chunk 拼接兜底）。
/// 供 [`CodeEditor::build_replace_all_payload`] 后台装配替换产物用（可能在诊断期调用，
/// 保证不 panic、逐字节与 `slice.to_string()` 一致）。
fn push_rope_slice(out: &mut String, rope: &ropey::Rope, range: Range<usize>) {
    let s = rope.slice(range);
    match s.as_str() {
        Some(a) => out.push_str(a),
        None => out.push_str(&s.to_string()),
    }
}

/// 大档「find 全部替换」的**后台构建产物**（[`CodeEditor::start_replace_all_background`]
/// 派后台线程逐件装配，主线程提交零重构建）：新全文 Rope + undo `Edit` 三分量。
/// 供 [`CodeEditor::build_replace_all_payload`] 产出、[`CodeEditor::finish_replace_all_background`]
/// （`view/document.rs`）消费——主线程提交只剩 O(1) 整树交换。
pub(super) struct AsyncReplacePayload {
    /// 整树交换目标：= 原文 `[..start)` + `new_span` + 原文 `[start+old_span.len())`
    /// （逐字节恒等于同步小档路径 `apply_edit` 后的全文，判别测试断言）。
    pub new_text: ropey::Rope,
    /// 首匹配起点（= undo `Edit.start`，新旧文中均锚定 `new_span` 起点）。
    pub start: usize,
    /// 被替换区间旧文（undo 回放文本）：`text_in_range(start..start+old_span.len())`。
    pub old_span: gpui::SharedString,
    /// 插入的新文（redo 回放文本；替换串 + 匹配间原文交替拼接）。
    pub new_span: gpui::SharedString,
    /// 新文行数（=`new_span` 换行数 + 1，注意行尾换行会产生幻影空行，同 `Buffer` 行模型）；
    /// 后台算好，主线程提交免一次 O(新文) `matches('\n')` 全扫（新文可达 ~8MB）。
    pub insert_rows: usize,
    /// 新文或旧文是否含括号字符（折叠候选/括号配对扫描登记触发）；后台算好（见
    /// `apply_replace_all_swap`——主线程免两次 O(新文) 字节扫描）。
    pub has_bracket: bool,
    /// **惰性撤销**匹配表：逐处命中的**旧坐标**（与 `orig`/`repl` 三件套随替换事务保存；
    /// 替代旧的 `original_rope` 全文快照——事务不持任何全文 Rope，undo/redo 时后台由
    /// 活文本 + 三件套重建，用户 126MB 档替换后内存回落 ≈ 活文本 + 匹配表）。
    pub matches: Vec<Range<usize>>,
    /// 惰性撤销二：逐处命中的**原文匹配段**（`Box<str>`，与 `matches` 平行；大小写不
    /// 敏感/正则下命中原段 ≠ 查词，逐段保存才可逐字节重建旧文）。
    pub orig: Vec<Box<str>>,
    /// 惰性撤销三：替换串（重建新文时逐段插入）。
    pub repl: Box<str>,
}

/// **后台**装配 [`AsyncReplacePayload`]：逐字复刻同步小档路径的「首→末匹配区间重建」
/// （[`CodeEditor::find_replace_all`] 的 new_span 拼接，匹配间原文保留）——但移到后台
/// 线程执行（主线程 240k 命中 span 拼接 ≈0.43s → 0），顺带产出整树交换目标 `new_text`
/// （原文 `[..first)` + `new_span` + 原文 `[last..)`）与 undo 用的 `old_span`（`[first..last]`
/// 单切片）**以及惰性撤销三件套**（`matches` 旧坐标 + 逐处原文段 `orig` + 替换串 `repl`——
/// 随替换事务保存，替代旧 `original_rope` 全文快照，见 [`AsyncReplacePayload`]）。
/// `matches` 须非空（调用方保证）：0 匹配与同词短路由调用方在后台先滤掉。
/// 构建在后台线程，内存开销（~3× 文档）落在后台栈/堆，主线程零大拷贝。
pub(super) fn build_replace_all_payload(
    rope: &ropey::Rope,
    matches: &[Range<usize>],
    repl: &str,
) -> AsyncReplacePayload {
    let first = matches[0].start;
    let last = matches[matches.len() - 1].end;
    // new_span：首→末匹配区间重建（与同步路径同逻辑；匹配间原文保留）。
    let mut new_span = String::new();
    let mut prev = first;
    for m in matches {
        push_rope_slice(&mut new_span, rope, prev..m.start);
        new_span.push_str(repl);
        prev = m.end;
    }
    push_rope_slice(&mut new_span, rope, prev..last);
    // 惰性撤销：逐命中原文段（旧坐标 matches 平行保存；供 undo/redo 后台重建旧文）。
    let mut orig: Vec<Box<str>> = Vec::with_capacity(matches.len());
    for m in matches {
        let mut seg = String::new();
        push_rope_slice(&mut seg, rope, m.clone());
        orig.push(seg.into_boxed_str());
    }
    // old_span（undo）：被替换区间旧文单切片。
    let old_span = rope.slice(first..last).to_string();
    // 行数与括号触发在后台顺带算好（主线程提交免 O(新文) 全扫，见 `apply_replace_all_swap`）。
    let insert_rows = new_span.matches('\n').count() + 1;
    let has_bracket = new_span.bytes().any(is_bracket_byte)
        || old_span.bytes().any(is_bracket_byte);
    // 整树交换目标：= 原文 [..first) + new_span + 原文 [last..)（逐字节恒等判别）。
    let mut new_full = String::with_capacity(first + new_span.len() + (rope.len() - last));
    push_rope_slice(&mut new_full, rope, 0..first);
    new_full.push_str(&new_span);
    push_rope_slice(&mut new_full, rope, last..rope.len());
    AsyncReplacePayload {
        new_text: ropey::Rope::from(new_full),
        start: first,
        old_span: old_span.into(),
        new_span: new_span.into(),
        insert_rows,
        has_bracket,
        matches: matches.to_vec(),
        orig,
        repl: repl.into(),
    }
}

/// 惰性撤销的**后台逆重建**（undo）：从「替换后活文本」+ 惰性三件套逐字节还原
/// 「替换前旧文本」全文 Rope。
///
/// 增量映射公式（替换为**非重叠左→右逐处**）：新坐标下第 k 段 repl 的起点
/// `ns_k = matches[k].start + shift_k`，`shift_k = Σ_{j<k}(repl.len() − orig[j].len())`；
/// 两侧 inter-match 原文逐字节不变 → 直接切片搬移。逆重建 = `live[..start]` +
/// Σ(inter-match 段 + orig[k]) + `live` 尾部。逐字节恒等（含大小写/正则命中原段）。
pub(crate) fn rebuild_undo_rope(
    live: &ropey::Rope,
    matches: &[Range<usize>],
    orig: &[Box<str>],
    repl: &str,
    start: usize,
) -> ropey::Rope {
    let mut out = String::with_capacity(live.len());
    // [..start] 前缀（首个命中前原文）逐字节保留（start = matches[0].start）。
    push_rope_slice(&mut out, live, 0..start);
    // prev = 上一 repl 段（新坐标）终点；shift = 累计 `repl.len−orig.len`（旧→新偏移）。
    let mut prev: isize = start as isize;
    let mut shift: isize = 0;
    for (k, m) in matches.iter().enumerate() {
        let orig_len = m.end - m.start;
        let ns = m.start as isize + shift;
        if ns > prev {
            push_rope_slice(&mut out, live, (prev as usize)..(ns as usize));
        }
        out.push_str(&orig[k]);
        shift += repl.len() as isize - orig_len as isize;
        prev = ns + repl.len() as isize;
    }
    if (live.len() as isize) > prev {
        push_rope_slice(&mut out, live, (prev as usize)..live.len());
    }
    ropey::Rope::from(out)
}

/// 惰性撤销的**后台正向重建**（redo）：从「替换前活文本」+ 惰性三件套逐字节还原
/// 「替换后新文本」全文 Rope。`matches` 为本事务**旧坐标**（＝ redo 前活文本坐标，
/// 匹配即在原位、**无需位移**——undo 重建才需要把旧坐标按累计增量映射进新坐标）。
/// 正向重建 = `old[..start]` + Σ(inter-match 段 + repl) + `old` 尾部；逐字节恒等。
/// `orig` 仅作对称签名保留（redo 只需 `matches` 的长度 `end-start`，不读原文段）。
pub(crate) fn rebuild_redo_rope(
    old: &ropey::Rope,
    matches: &[Range<usize>],
    _orig: &[Box<str>],
    repl: &str,
    start: usize,
) -> ropey::Rope {
    let mut out = String::with_capacity(old.len());
    // [..start] 前缀（首个命中前原文）逐字节保留（start = matches[0].start）。
    push_rope_slice(&mut out, old, 0..start);
    let mut prev: usize = start;
    for m in matches {
        if m.start > prev {
            push_rope_slice(&mut out, old, prev..m.start);
        }
        out.push_str(repl);
        prev = m.end;
    }
    if old.len() > prev {
        push_rope_slice(&mut out, old, prev..old.len());
    }
    ropey::Rope::from(out)
}

// -------------------------------------------------------------------------
// 编辑区内查找（Ctrl+F / F3 / Shift+F3）——接线层：状态机在 `crate::editor::find`，
// 本层只做输入框/焦点/防抖/滚动/绘制接线，不堆积匹配逻辑。
// -------------------------------------------------------------------------

/// 输入防抖时长（ms）：输入停止后这么多毫秒才重算匹配（打字不逐键全量扫）。
const FIND_DEBOUNCE_MS: u64 = 200;

/// 跳转行输入防抖时长（ms）：每次输入变化防抖这么多毫秒后解析 + clamp + 跳转
/// （实时逐键跳转但不做无谓重活；Enter 立即 flush 取消防抖）。
const GOTO_DEBOUNCE_MS: u64 = 300;

/// WY_TRACE 操作会话起手：调用方一次性 `trace_active()` 门控后传入 `trace`；仅开启且
/// 无在途操作时起一段 find 操作（不覆盖编辑/滚动会话；关闭时不查环境变量也不采样）。
fn find_trace_begin(trace: bool, kind: &'static str, detail: &str) {
    if trace && !crate::prof::op_pending() {
        crate::prof::op_start_detail(kind, detail);
    }
}

/// find 卡片图标按钮（上一项 / 下一项 / 关闭）：渲染层入口 + 悬停提示标识。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum FindBtn {
    #[default]
    Prev,
    Next,
    Close,
}

impl FindBtn {
    /// 按钮图标（复用 `ui::icon` 线性图标：上一项 = ChevronUp、下一项 = ChevronDown、
    /// 关闭 = WindowClose；单色 currentColor 由调用方传 `text_color` 上色）。
    pub(crate) fn icon_name(&self) -> ui::icon::IconName {
        match self {
            FindBtn::Prev => ui::icon::IconName::ChevronUp,
            FindBtn::Next => ui::icon::IconName::ChevronDown,
            FindBtn::Close => ui::icon::IconName::WindowClose,
        }
    }

    /// 元素 id（既有 find-* 命名稳定性约束内新增）。
    pub(crate) fn id(&self) -> &'static str {
        match self {
            FindBtn::Prev => "find-prev-btn",
            FindBtn::Next => "find-next-btn",
            FindBtn::Close => "find-close-btn",
        }
    }

    /// 悬停提示文案（中文小浮层）。
    pub(crate) fn tip_label(&self) -> &'static str {
        match self {
            FindBtn::Prev => "上一项",
            FindBtn::Next => "下一项",
            FindBtn::Close => "关闭",
        }
    }
}

/// find 卡片开关（正则 / 大小写 / 整词）：渲染层入口 + 元素 id。开关是**有状态** toggle
/// （开 = 命中标记亮），与图标按钮（`FindBtn`）形态不同，各自独立渲染。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FindToggle {
    /// 正则模式开关（`"正则"`；on = 命中）。
    Regex,
    /// 大小写敏感开关（`"Aa"`；on = 区分大小写）。
    Case,
    /// 整词匹配开关（`"ab"`，对齐 VSCode「ab」语义；on = 词边界后滤）。
    WholeWord,
}

impl FindToggle {
    /// 元素 id（find-* 命名稳定性约束内新增）。
    pub(crate) fn id(&self) -> &'static str {
        match self {
            FindToggle::Regex => "find-regex-toggle",
            FindToggle::Case => "find-case-toggle",
            FindToggle::WholeWord => "find-whole-word-toggle",
        }
    }

    /// 开关标签文字（VSCode 风格：`Aa` 大小写 / `ab` 整词 / `.*` 正则）。
    pub(crate) fn label(&self) -> &'static str {
        match self {
            FindToggle::Regex => ".*",
            FindToggle::Case => "Aa",
            FindToggle::WholeWord => "ab",
        }
    }

    /// 悬停提示文案（中文小浮层；风格对齐 `FindBtn::tip_label`）。
    pub(crate) fn tip_label(&self) -> &'static str {
        match self {
            FindToggle::Case => "区分大小写",
            FindToggle::WholeWord => "全字匹配",
            FindToggle::Regex => "使用正则表达式",
        }
    }

    /// 当前开关开态（均默认关）。
    pub(crate) fn is_on(&self, find: &crate::editor::find::FindOverlay) -> bool {
        match self {
            FindToggle::Regex => find.regex,
            FindToggle::Case => find.case_sensitive,
            FindToggle::WholeWord => find.whole_word,
        }
    }
}

/// 开关 chip 状态色（纯函数，供渲染与单测复用）：`active` = accent 强调（18% 底 +
/// 60% 边 + 前景）；inactive 常态透明底，hover = selected_bg，pressed = pressed_bg。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FindToggleColors {
    pub bg: gpui::Hsla,
    pub border: gpui::Hsla,
    pub fg: gpui::Hsla,
}

/// 开关 chip 视觉状态纯函数（亮/暗主题均取 `ui::theme` 语义色，不写死颜色）。
pub(crate) fn find_toggle_colors(
    active: bool,
    hovered: bool,
    pressed: bool,
    colors: &ui::theme::ColorScheme,
) -> FindToggleColors {
    let accent: gpui::Hsla = colors.accent.into();
    let fg: gpui::Hsla = colors.fg.into();
    let fg_muted: gpui::Hsla = colors.fg_muted.into();
    let border: gpui::Hsla = colors.border.into();
    let selected_bg: gpui::Hsla = colors.selected_bg.into();
    let pressed_bg: gpui::Hsla = colors.pressed_bg.into();
    if active {
        let bg = if pressed {
            accent.opacity(0.28)
        } else if hovered {
            accent.opacity(0.24)
        } else {
            accent.opacity(0.18)
        };
        FindToggleColors {
            bg,
            border: accent.opacity(0.60),
            fg,
        }
    } else if pressed {
        FindToggleColors {
            bg: pressed_bg,
            border,
            fg,
        }
    } else if hovered {
        FindToggleColors {
            bg: selected_bg,
            border,
            fg,
        }
    } else {
        FindToggleColors {
            bg: gpui::transparent_black(),
            border: gpui::transparent_black(),
            fg: fg_muted,
        }
    }
}

/// 替换/全部替换文本按钮状态色（纯函数）：可用 = 常态 selected_bg / hover accent 18%
/// / pressed accent 28% + 前景；禁用 = 透明底 + `fg_disabled` 置灰。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FindReplaceButtonColors {
    pub bg: gpui::Hsla,
    pub fg: gpui::Hsla,
}

/// 替换按钮视觉状态纯函数（hover/pressed/disabled 三态齐；亮暗主题走语义色）。
pub(crate) fn find_replace_button_colors(
    enabled: bool,
    hovered: bool,
    pressed: bool,
    colors: &ui::theme::ColorScheme,
) -> FindReplaceButtonColors {
    let fg: gpui::Hsla = colors.fg.into();
    if !enabled {
        return FindReplaceButtonColors {
            bg: gpui::transparent_black(),
            fg: colors.fg_disabled.into(),
        };
    }
    let accent: gpui::Hsla = colors.accent.into();
    let bg = if pressed {
        accent.opacity(0.28)
    } else if hovered {
        accent.opacity(0.18)
    } else {
        colors.selected_bg.into()
    };
    FindReplaceButtonColors { bg, fg }
}

/// find 卡片悬停提示目标：图标按钮（`FindBtn`）与内嵌开关 chip（`FindToggle`）
/// 共用同一套延迟/显隐状态与 `find-tip` 浮层。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FindTipTarget {
    Btn(FindBtn),
    Toggle(FindToggle),
}

impl FindTipTarget {
    /// 悬停提示文案（中文小浮层）。
    pub(crate) fn tip_label(&self) -> &'static str {
        match self {
            FindTipTarget::Btn(btn) => btn.tip_label(),
            FindTipTarget::Toggle(toggle) => toggle.tip_label(),
        }
    }

    /// 稳定槽位下标（0..6）：`FindTipState::targets` 的 bounds cell 按此索引。
    pub(crate) fn index(&self) -> usize {
        match self {
            FindTipTarget::Btn(FindBtn::Prev) => 0,
            FindTipTarget::Btn(FindBtn::Next) => 1,
            FindTipTarget::Btn(FindBtn::Close) => 2,
            FindTipTarget::Toggle(FindToggle::Case) => 3,
            FindTipTarget::Toggle(FindToggle::WholeWord) => 4,
            FindTipTarget::Toggle(FindToggle::Regex) => 5,
        }
    }
}

/// find 卡片全部悬停提示目标数（3 图标钮 + 3 开关 chip）。
pub(crate) const FIND_TIP_TARGET_COUNT: usize = 6;

/// find 悬停提示浮层与按钮盒上缘的竖直间距（px）：对齐音乐播放器
/// `crates/music/src/view/mod.rs` 的 `TOOLTIP_GAP_PX = 10.0`——浮层底边中点锚在
/// 按钮盒上方该距离处（`Anchor::BottomCenter`）。
pub(crate) const FIND_TIP_GAP_PX: f32 = 10.0;

/// find 卡片悬停提示状态（本地小浮层，无全局浮层机制）：当前悬停目标 +
/// 是否已过延迟显示期。延迟排单走 `cx.spawn` + 后台 timer（到点仍悬停该目标才 shown），
/// 无需跨帧持久计时器（离开即清、关闭即复位；换目标由目标相等自检防旧 timer 串台）。
/// 各目标按钮自身窗口坐标盒由 prepaint canvas 写入 `targets`（同音乐 `theme::bounds_canvas`）。
#[derive(Debug)]
pub(crate) struct FindTipState {
    /// 当前悬停的目标（None = 未悬停）。
    pub(crate) hover: Option<FindTipTarget>,
    /// 是否已显示提示（延迟 [`FIND_TIP_DELAY_MS`] 到期且仍悬停该目标）。
    pub(crate) shown: bool,
    /// 各提示目标的按钮窗口坐标盒（下标 = [`FindTipTarget::index`]；默认 0 大小）。
    pub(crate) targets: [Rc<Cell<Bounds<Pixels>>>; FIND_TIP_TARGET_COUNT],
}

impl Default for FindTipState {
    fn default() -> Self {
        Self {
            hover: None,
            shown: false,
            targets: std::array::from_fn(|_| Rc::new(Cell::new(Bounds::default()))),
        }
    }
}

impl FindTipState {
    /// 当前应显示的提示目标（hover 且已过延迟）；无则 `None`。
    pub(crate) fn shown_target(&self) -> Option<FindTipTarget> {
        if self.shown { self.hover } else { None }
    }

    /// 指定按钮当前是否悬停（渲染层 hover 视觉派生）。
    pub(crate) fn hovering_btn(&self, btn: FindBtn) -> bool {
        self.hover == Some(FindTipTarget::Btn(btn))
    }

    /// 目标按钮的窗口坐标盒 cell（渲染层挂 `bounds_canvas`、提示浮层读取）。
    pub(crate) fn target_cell(&self, target: FindTipTarget) -> Rc<Cell<Bounds<Pixels>>> {
        self.targets[target.index()].clone()
    }

    /// 图标按钮（Prev/Next/Close）的窗口坐标盒 cell。
    pub(crate) fn btn_bounds_cell(&self, btn: FindBtn) -> Rc<Cell<Bounds<Pixels>>> {
        self.target_cell(FindTipTarget::Btn(btn))
    }

    /// 开关 chip（Aa/ab/.*）的窗口坐标盒 cell。
    pub(crate) fn toggle_bounds_cell(&self, toggle: FindToggle) -> Rc<Cell<Bounds<Pixels>>> {
        self.target_cell(FindTipTarget::Toggle(toggle))
    }

    /// 当前应显示提示目标的按钮盒（宽/高为 0 = 首帧尚未 prepaint，返回 None 跳过浮层）。
    pub(crate) fn shown_bounds(&self) -> Option<Bounds<Pixels>> {
        let target = self.shown_target()?;
        let b = self.targets[target.index()].get();
        (b.size.width.as_f32() > 0.0 && b.size.height.as_f32() > 0.0).then_some(b)
    }
}

/// find 卡片按钮悬停提示的浮现延迟（ms）：扫过按钮时不闪现，停留该时长仍悬停才显示。
const FIND_TIP_DELAY_MS: u64 = 400;

impl CodeEditor {
    /// 打开 find 条（Ctrl+F）：输入框自动聚焦 + 自动带上最近一次查询（若有）。
    /// 首次打开/关闭后重开复位折叠替换行（`replace_revealed=false`）；已打开时保留当前
    /// 展开态（不重锚/不重扫/不移动）。
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find_impl(window, cx, false);
    }

    /// Ctrl+H：打开/聚焦替换（对齐 VSCode 语义）：非只读强制展开替换行；无选区聚焦
    /// find，单行选区 seed 查询并聚焦 replace；已打开时在 find/replace 间切换焦点
    /// （不重锚/不重扫/不滚动，除非 seed 才更新查询重扫）。只读不展开不 seed
    /// （关闭态只打开折叠 find 并聚焦 find；既有展开旧态不动）。
    pub fn open_find_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find_impl(window, cx, true);
    }

    fn open_find_impl(&mut self, window: &mut Window, cx: &mut Context<Self>, force_reveal: bool) {
        // 首次打开懒创建输入框实体 + 订阅「文本变化 → 置脏 + 防抖；Enter/Esc（组件
        // 统一上抛 Submit/Cancel）→ 导航 / 关闭」。
        if self.find_input.is_none() {
            let input = cx.new(|cx| {
                ui::input::InputState::new(window, cx)
                    .placeholder("查找…")
                    // 单行框：粘贴多行文本折叠为单空格（"aa\nbb" → "aa bb"）。
                    .paste_mode(ui::input::PasteMode::StripNewlines)
            });
            let input_entity = input.clone();
            let weak_ed = cx.weak_entity();
            self._find_sub = Some(window.subscribe(&input, cx, move |_, ev, window, cx| {
                let Some(ed) = weak_ed.upgrade() else {
                    return;
                };
                ed.update(cx, |ed, cx| match ev {
                    ui::input::InputEvent::Change => {
                        let q = input_entity.read(cx).value().to_string();
                        if ed.find.pending_echo.as_deref() == Some(q.as_str()) {
                            ed.find.pending_echo = None;
                            ed.find_query_echoed(q, cx);
                        } else {
                            ed.find.pending_echo = None;
                            ed.find_query_changed(q, cx);
                        }
                    }
                    ui::input::InputEvent::Submit { shift } => ed.find_step(!shift, cx),
                    ui::input::InputEvent::Cancel => ed.close_find(window, cx),
                });
            }));
            self.find_input = Some(input);
        }
        // 替换输入框（懒创建一次）：文本变化 → 同步替换串（不重扫，仅影响替换动作）；
        // 替换框内 Enter/Shift+Enter → 单处替换；Esc → 关条（同 find 输入框）。
        if self._find_replace_sub.is_none() {
            let input = cx.new(|cx| {
                ui::input::InputState::new(window, cx)
                    .placeholder("替换为…")
                    .paste_mode(ui::input::PasteMode::StripNewlines)
            });
            let input_entity = input.clone();
            let weak_ed = cx.weak_entity();
            self._find_replace_sub =
                Some(window.subscribe(&input, cx, move |_, ev, window, cx| {
                    let Some(ed) = weak_ed.upgrade() else {
                        return;
                    };
                    ed.update(cx, |ed, cx| match ev {
                        ui::input::InputEvent::Change => {
                            ed.find_replace_text = input_entity.read(cx).value().to_string();
                            cx.notify();
                        }
                        ui::input::InputEvent::Submit { .. } => ed.find_replace_current(cx),
                        ui::input::InputEvent::Cancel => ed.close_find(window, cx),
                    });
                }));
            self.find_replace = Some(input);
        }
        // 焦点判定：在聚焦任何输入框前读当前焦点（find/replace 输入框是否持焦）。
        let find_focused = self
            .find_input
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let replace_focused = self
            .find_replace
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let was_open = self.find.open;
        if was_open {
            if !force_reveal {
                // 已打开时重复 Ctrl+F：只聚焦 find 输入框（不重锚、不重扫、不移动/不滚，
                // 且保留当前替换行展开态）。
                self.focus_find_input(window, cx);
                cx.notify();
                return;
            }
            // 已打开 Ctrl+H。
            if self.readonly {
                // 只读：不展开/不 seed、不改变既有展开旧态；聚焦 find。
                self.focus_find_input(window, cx);
                cx.notify();
                return;
            }
            self.find.set_replace_revealed(true);
            if find_focused {
                // find 输入已聚焦 → 切 replace 输入（不改 query/不扫/不锚）。
                self.focus_replace_input(window, cx);
            } else if replace_focused {
                // replace 输入已聚焦 → 切回 find 输入（展开态保持 true）。
                self.focus_find_input(window, cx);
            } else if self.seed_find_from_selection(window, cx) {
                // 编辑器有单行选区 → seed 查询 + Inspect 重扫落地 + 聚焦 replace。
                self.focus_replace_input(window, cx);
            } else {
                // 无选区/空或多行选区 → 聚焦 find。
                self.focus_find_input(window, cx);
            }
            cx.notify();
            return;
        }
        // 关闭态打开：捕获查找起点 = 编辑器当前选区活动端（光标）。
        self.find.set_start_position(self.selection.head());
        self.find.open_bar();
        if force_reveal && !self.readonly {
            self.find.set_replace_revealed(true);
        }
        self.find.land_intent = FindLandIntent::Inspect;
        self.find.pending_land = None;
        self.find.pending_nav = None;
        self.find_tip = FindTipState::default();
        // Ctrl+H 且非只读且焦点不在 find/replace 输入且有单行非空选区 → seed；
        // Ctrl+F/只读/无选区/多行选区不 seed。
        let seed = if force_reveal && !self.readonly && !find_focused && !replace_focused {
            self.find_selection_seed()
        } else {
            None
        };
        if let Some(seed) = seed {
            self.apply_find_seed(seed, window, cx);
            // 替换串同样回显（持久化，同 `find_replace_text`）。
            self.echo_find_replace_text(window, cx);
            self.focus_replace_input(window, cx);
            // seed 后按 Inspect 真正扫描并落地（保留选区/滚动/start_position）。
            if !self.find.query.is_empty() {
                self.find_scan_land(cx);
            }
            cx.notify();
            return;
        }
        // 首次打开（或上次 Esc 关闭后再次打开）：把最近一次查询带进输入框回显。
        // 回显触发的 Change 走 `pending_echo` guard → 分类为 Inspect（不当作输入 MoveAfter）。
        if let Some(input) = self.find_input.clone() {
            let q = self.find.query.clone();
            let shown = input.read(cx).value().to_string();
            if shown != q {
                self.find.pending_echo = Some(q.clone());
                input.update(cx, |s, scx| s.replace(q, window, scx));
            }
        }
        self.echo_find_replace_text(window, cx);
        // 输入框自动聚焦（Ctrl+F / Ctrl+H 无选区或只读都聚焦 find）。
        self.focus_find_input(window, cx);
        // 有旧查询：按 Inspect 恢复缓存或发起扫描（不选匹配、不移动 selection、不滚动）。
        if !self.find.query.is_empty() {
            self.find_scan_land(cx);
        }
        cx.notify();
    }

    /// 选区 seed 文本（Ctrl+H）：非只读 + 选区非空单行（无 `\n`/`\r`）+ 按正则开关转义。
    /// 焦点守卫（不在 find/replace 输入）由调用方判定。
    fn find_selection_seed(&self) -> Option<String> {
        if self.readonly {
            return None;
        }
        let range = self.selection.range();
        if range.is_empty() {
            return None;
        }
        let text = self.buffer.text_in_range(range);
        seed_query_from_selection(&text, self.find.regex)
    }

    /// 把 seed 查询词写入查找状态与输入框（`pending_echo` 守卫防 Change 被当用户输入
    /// MoveAfter/重复扫），置脏 + 推进 `scan_epoch` 丢弃旧在途/防抖，意图 Inspect
    /// （保留原选区、不滚动、`start_position` 保持打开时值）。
    fn apply_find_seed(&mut self, seed: String, window: &mut Window, cx: &mut Context<Self>) {
        self.find.query = seed.clone();
        self.find.invalidate();
        self.find.land_intent = FindLandIntent::Inspect;
        self.find.pending_land = None;
        self.find.pending_nav = None;
        self.find.pending_echo = None;
        if let Some(input) = self.find_input.clone() {
            let shown = input.read(cx).value().to_string();
            if shown != seed {
                self.find.pending_echo = Some(seed.clone());
                input.update(cx, |s, scx| s.replace(seed, window, scx));
            }
        }
    }

    /// 已打开 Ctrl+H 的编辑器选区 seed：写入查询 + Inspect 重扫落地；返回是否 seed。
    fn seed_find_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(seed) = self.find_selection_seed() else {
            return false;
        };
        self.apply_find_seed(seed, window, cx);
        self.find_scan_land(cx);
        true
    }

    /// 替换串回显进替换输入框（持久化，同 `find_replace_text`）。
    fn echo_find_replace_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.find_replace.clone() {
            let v = self.find_replace_text.clone();
            if !v.is_empty() {
                input.update(cx, |s, scx| s.replace(v, window, scx));
            }
        }
    }

    /// 聚焦 find 输入框（未创建则 no-op）。
    fn focus_find_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.find_input.clone() {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    /// 聚焦替换输入框（未创建则 no-op）。
    fn focus_replace_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.find_replace.clone() {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    /// 关闭 find 条（Esc）：移除全部高亮、保留 last query 供 F3 复用、焦点归还编辑器。
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.close_bar();
        self.find_tip = FindTipState::default();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// F3：复用该 tab 上次查询 → 下一个；无上次查询则不动作。
    pub fn find_next(&mut self, cx: &mut Context<Self>) {
        self.find_step(true, cx);
    }

    /// Shift+F3：复用该 tab 上次查询 → 上一个；无上次查询则不动作。
    pub fn find_prev(&mut self, cx: &mut Context<Self>) {
        self.find_step(false, cx);
    }

    /// 输入框回显（`open_find` 的 `replace(old_query)` → Change guard）：对齐 VSCode
    /// `research(false)`，只保证查询词一致并按 Inspect 刷新 current，不按用户输入走 MoveAfter。
    fn find_query_echoed(&mut self, query: String, cx: &mut Context<Self>) {
        self.find.pending_echo = None;
        self.find.doc_id = self.buffer.id();
        if self.find.query != query {
            self.find.query = query;
        }
        self.find.land_intent = FindLandIntent::Inspect;
        let ver = self.buffer.version();
        if !self.find.query.is_empty()
            && self.find.matches_current(ver)
            && !self.find.dirty
        {
            self.find_apply_landing(self.find.is_complete(), cx);
        }
        cx.notify();
    }

    /// 用户真正改查询词后的统一重扫前置：清 current/旧 pending，意图 = 从查找起点向后找
    /// （`start_position` 优先，否则当前选区 head）。
    fn find_begin_user_query(&mut self) {
        self.find.invalidate();
        let anchor = self
            .find
            .start_position
            .unwrap_or_else(|| self.selection.head());
        self.find.land_intent = FindLandIntent::MoveAfter { anchor };
    }

    /// 输入框文本变化（订阅回调）：更新查询词并走防抖重算。
    /// 显式清空成 "" → **同步清 last_query**（防「清空→关→开」复活旧词，见 fix #3）
    /// 且不排防抖、直接落地空态（空框/空结果/不扫描）。
    fn find_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.find.pending_echo = None;
        self.find.query = query;
        if self.find.query.is_empty() {
            // fix #3：显式清空 = 用户不再想保留该词 → 同步清 last_query（open_bar 只
            // 在 query 为空时复活 last_query，清掉后重开即空框；F3 无词自然 no-op）。
            self.find.last_query.clear();
            self.find.invalidate();
            self.find_scan_land(cx);
        } else {
            self.find_begin_user_query();
            self.schedule_find_debounce(cx);
        }
        cx.notify();
    }

    /// 显式光标/选区变化同步查找锚点（VSCode `findDecorations._startPosition` 语义）：
    /// 键盘移动/选区、鼠标点击/拖选/多击、IME 选区、undo/redo 选区恢复、goto/钉头跳转、
    /// 程序化跳转（`set_caret_to`）等**显式**路径调用。仅在查找栏打开或高亮可见时写入
    /// （find 关闭时不写脏锚）；find 自身产生的选区（`find_select_match_silent`/落地/
    /// 导航）绝不调用本 helper。
    pub(super) fn sync_find_anchor_from_selection(&mut self) {
        if !self.find.open && !self.find.visible {
            return;
        }
        self.find.set_start_position(self.selection.head());
    }

    /// 文本编辑失效（insert/undo/redo 编辑主链调用）：匹配表按版本重算（防抖同一条路径）。
    /// 编辑后重扫固定 Inspect（不 focus_first / 不 reveal / 不跳顶）；顺带把 start_position
    /// 更新为当前 selection.head（为 F1b2/替换铺垫）。
    pub(super) fn find_edit_invalidate(&mut self, cx: &mut Context<Self>) {
        if !self.find.open && !self.find.visible {
            return; // 未在查找（也未经 F3 拉高亮）：编辑无需重算。
        }
        self.sync_find_anchor_from_selection();
        self.find.invalidate();
        self.find.land_intent = FindLandIntent::Inspect;
        self.schedule_find_debounce(cx);
    }

    /// 防抖调度：每变化一次起一个 200ms 任务；到期用「最新查询词」重扫，仅最新代号落地。
    fn schedule_find_debounce(&mut self, cx: &mut Context<Self>) {
        let epoch = self.find.scan_epoch;
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_executor()
                .timer(Duration::from_millis(FIND_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |ed, cx| {
                // 关条守卫（镜像 goto_flush）：`close_bar` 不清 `scan_epoch`，Esc/× 关条后
                // 残留防抖到期若不拦会 `find_scan_land` 重新拉起高亮（幽灵高亮）。
                if !ed.find.open && !ed.find.visible {
                    return;
                }
                if epoch == ed.find.scan_epoch {
                    ed.find_scan_land(cx);
                }
            });
        })
        .detach();
    }

    /// 用**当前查询词 + 当前开关**重扫并落地（防抖到期 / Enter / F3 导航共用）。
    /// 高亮路径维持 [`FIND_MATCH_CAP`] 上限（与「全部替换」的 cap=None 区分）。
    ///
    /// **大档后台化**：文档行数 > [`config::limits::FIND_ASYNC_MAX_LINES`] 时不再主线程
    /// 同步全档扫（防 3.29M 行档逐键查稀有词卡死），改走 [`Self::start_find_background`]
    /// ——UI 主线程立即返回（沿用上次结果/空），后台两阶段落地（A 秒出首结果「i/200+」、
    /// B 后台升级精确 total/桶画像）；小档（≤ 阈值）保持既有同步路径 **逐字节不变**（零回归）。
    fn find_scan_land(&mut self, cx: &mut Context<Self>) {
        // 消费脏标记：本次落地/起扫即清（否则每次导航都误判「待重算」重定位回首个）；
        // 后台落地以 `scan_epoch` 代号核准（见 `start_find_background`），不依赖脏位。
        self.find.dirty = false;
        // 绑定当前文档身份：缓存恢复/匹配表新鲜度按 doc_id 校验（换文档 version 归零仍拒绝旧结果）。
        self.find.doc_id = self.buffer.id();
        let ver = self.buffer.version();
        // 空查询（用户显式清空 / 空框）→ 不扫描，直接落地空态（matches 与 query 对齐
        // → status「无匹配」、无高亮；`land` 同步清 total/桶与 last_query）。
        if self.find.query.is_empty() {
            self.find.land(ver, String::new(), Vec::new(), false, false);
            self.find.pending_land = None;
            self.find.pending_nav = None;
            self.find.land_intent = FindLandIntent::Keep;
            cx.notify();
            return;
        }
        // 同词重开/关条后 F3：结果已在缓存且键一致 → **零扫描恢复**（免整档重扫、
        // 不出「扫描中」，重开直接可交互）。恢复后按意图 Inspect/Keep 处理（不选/不滚）。
        if self.find.restore_cached(ver) {
            let complete = self.find.is_complete();
            self.find_apply_landing(complete, cx);
            // Partial 缓存不是完整结果：续扫补全（Degraded 是稳定终态，不重扫）。
            if !complete {
                self.find.land_intent = FindLandIntent::Inspect;
                self.find.scanning = true;
                let trace = crate::prof::trace_active();
                self.start_find_background(trace, cx);
            }
            cx.notify();
            return;
        }
        // 展示结果已新鲜（同词已落地、无编辑/开关变更在途）→ 不重扫，但仍按当前意图
        // 落地（例如 ensure/重开 Inspect 只需更新 current，不选匹配）。
        if self.find.fresh_for(ver, &self.find.query) {
            let complete = self.find.is_complete();
            self.find_apply_landing(complete, cx);
            cx.notify();
            return;
        }
        let trace = crate::prof::trace_active();
        if self.buffer.line_count() > config::limits::FIND_ASYNC_MAX_LINES {
            find_trace_begin(trace, "find_scan", "path=async");
            self.find.scanning = true; // 在途态：结果未落地前 status 显示「扫描中…」
            self.start_find_background(trace, cx);
            return;
        }
        find_trace_begin(trace, "find_scan", "path=sync");
        let query = self.find.query.clone();
        let options = crate::editor::find::FindOptions {
            regex: self.find.regex,
            case_sensitive: self.find.case_sensitive,
            whole_word: self.find.whole_word,
            cap: Some(crate::editor::find::FIND_MATCH_CAP),
        };
        let no_special_fold = self.resolve_find_no_special_fold(&query, options);
        let t_scan = trace.then(std::time::Instant::now);
        let (matches, capped) = crate::editor::find::compute_matches_with_no_special_fold(
            &self.buffer,
            &query,
            options,
            no_special_fold,
        );
        if let Some(t) = t_scan {
            crate::prof::end("find.scan", t);
        }
        let t_land = trace.then(std::time::Instant::now);
        self.find.land(ver, query, matches, capped, false);
        // 同步完整（!capped）按完整态处理（无候选可回绕首匹配）；capped 前缀按部分态
        // 处理（锚后无候选挂 pending_land，待后台 B 完整后回绕/定位）。
        self.find_apply_landing(!capped, cx);
        if let Some(t) = t_land {
            crate::prof::end("find.land", t);
        }
        cx.notify();
        // 同步首落命中仍超上限（`capped`）→ 复用既有后台续扫把精确 total/桶 + 全量匹配
        // 补上，使「i/200+」只是过渡态。
        if capped {
            self.start_find_background(trace, cx);
        }
    }

    /// 解析「文档无 ſ/K」memo（同步路径用；仅含 s/k 的忽略大小写 ASCII 字面量需要）：
    /// 命中 memo 直接复用；未命中只读探针一次并带 `(id, version)` 守卫写回，避免每次
    /// 查询重扫全文。含 ſ/K 返回 false（matcher 仍走 regex 保 Unicode 折叠恒等）。
    fn resolve_find_no_special_fold(
        &mut self,
        query: &str,
        options: crate::editor::find::FindOptions,
    ) -> bool {
        if !crate::editor::find::needs_no_special_fold_probe(query, options) {
            return false;
        }
        if let Some(v) = self.buffer.find_no_special_fold() {
            return v;
        }
        let doc_id = self.buffer.id();
        let ver = self.buffer.version();
        let value = crate::editor::find::rope_no_special_fold(self.buffer.text());
        if self.buffer.id() == doc_id && self.buffer.version() == ver {
            self.buffer.set_find_no_special_fold(value);
        }
        value
    }

    /// 静默选中完整匹配范围（不调用会 `reveal_caret` 的 `set_selection_range`）：
    /// 触发 SelectionChanged / caret.kick / notify，保持高亮与光标正常。
    fn find_select_match_silent(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let start = self.buffer.clip(range.start);
        let end = self.buffer.clip(range.end);
        self.selection = crate::editor::Selection::from_range(start, end);
        self.undo.set_cooperative(false);
        self.caret.kick();
        cx.emit(EditorEvent::SelectionChanged);
        cx.notify();
    }

    /// 仅目标不在可见视口时纵向 reveal（视口内 no-op，纵向滚动；横向后置）。
    fn reveal_find_match(&mut self, range: Range<usize>) {
        self.reveal_find_range_if_outside(range);
    }

    /// 设置 current 为 `idx` → 静默选中整匹配 → 仅视口外 reveal。
    fn select_and_reveal_find_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        self.find.current = Some(idx);
        if let Some(r) = self.find.matches.get(idx).cloned() {
            self.find_select_match_silent(r.clone(), cx);
            self.reveal_find_match(r);
        }
    }

    /// 阶段 A 前缀（Partial）下 Prev 是否安全直接单步：仅当当前选区起点仍在前缀覆盖
    /// 范围内（`selection.start <= 前缀末匹配 end`）——否则未知匹配可能落在前缀尾与
    /// 选区之间，直接 `prev_before` 会错误回跳前缀末匹配，须挂 pending_nav 等 B。
    /// 边界含等号：`selection.start == last.end` 时 `prev_before` 取 last 恰为全局最近。
    fn find_partial_prev_safe(&self) -> bool {
        self.find
            .matches
            .last()
            .is_some_and(|last| self.selection.start() <= last.end)
    }

    /// 按当前选区在已有 matches 内试一步导航；`settled` 时边界回绕（next→0 / prev→last）。
    fn find_nav_attempt(&mut self, next: bool, settled: bool, cx: &mut Context<Self>) -> bool {
        if self.find.matches.is_empty() {
            return false;
        }
        let sel = self.selection;
        let idx = if next {
            match move_after(&self.find.matches, sel.end(), false) {
                Some(i) => Some(i),
                None if settled => move_after(&self.find.matches, sel.end(), true),
                None => None,
            }
        } else {
            match prev_before(&self.find.matches, sel.start()) {
                Some(i) => Some(i),
                None if settled => Some(self.find.matches.len() - 1),
                None => None,
            }
        };
        if let Some(i) = idx {
            self.select_and_reveal_find_index(i, cx);
            true
        } else {
            false
        }
    }

    /// 扫描落地后按 `land_intent`/`pending_land`/`pending_nav` 执行落地策略：
    /// `complete` = 当前是部分前缀（false）还是完整/降级终态（true）。
    fn find_apply_landing(&mut self, complete: bool, cx: &mut Context<Self>) {
        let intent = std::mem::replace(&mut self.find.land_intent, FindLandIntent::Keep);
        let degraded = self.find.is_degraded();
        // 用户在扫描在途按了 Enter/Shift+Enter（pending_nav）：**导航意图优先**，跳过
        // MoveAfter/Inspect 的当前匹配选区动作与 pending_land，直接从原 selection 走
        // pending_nav 单步（阶段 A/B 落地同款），防止「先选锚后匹配 i，再从 i 步进」
        // 多走一格（Enter 落 i+1 / Prev 选回自身）。A 前缀内安全即走，边界未知继续挂起。
        let has_pending_nav = self.find.pending_nav.is_some();
        if has_pending_nav {
            self.find.pending_land = None;
        } else {
            match intent {
                FindLandIntent::Keep => {}
                FindLandIntent::Inspect => {
                    let selection = self.selection.range();
                    let current = find_current_for_selection(&self.find.matches, selection);
                    self.find.current = current;
                    if current.is_none() && !complete {
                        self.find.pending_land = Some(FindLandIntent::Inspect);
                    } else {
                        self.find.pending_land = None;
                    }
                }
                FindLandIntent::MoveAfter { anchor } => {
                    // 锚点取**当前** start_position（防抖/长扫描期间显式光标 hooks 已刷新；
                    // 旧快照仅在无 start_position 时兜底——防按旧锚跳）。
                    let anchor = self.find.start_position().unwrap_or(anchor);
                    // 部分前缀严格向后不回绕；完整终态才回绕；降级终态不回绕。
                    let wrap = complete && !degraded;
                    match move_after(&self.find.matches, anchor, wrap) {
                        Some(i) => {
                            self.find.pending_land = None;
                            self.select_and_reveal_find_index(i, cx);
                        }
                        None => {
                            self.find.current = None;
                            self.find.pending_land = if complete {
                                None
                            } else {
                                Some(FindLandIntent::MoveAfter { anchor })
                            };
                        }
                    }
                }
            }
            if complete {
                if let Some(pending) = self.find.pending_land.take() {
                    match pending {
                        FindLandIntent::MoveAfter { anchor } => {
                            // 锚点同取当前 start_position（B 落地前显式光标移动也生效）。
                            let anchor = self.find.start_position().unwrap_or(anchor);
                            // 完整 B：锚后无候选才回绕首匹配；降级终态不回绕。
                            let wrap = !degraded;
                            match move_after(&self.find.matches, anchor, wrap) {
                                Some(i) => self.select_and_reveal_find_index(i, cx),
                                None => self.find.current = None,
                            }
                        }
                        FindLandIntent::Inspect => {
                            // 部分阶段无候选的 Inspect：B 只更新 current，不移动 selection。
                            let selection = self.selection.range();
                            self.find.current =
                                find_current_for_selection(&self.find.matches, selection);
                        }
                        FindLandIntent::Keep => {}
                    }
                }
            }
        }
        // 等待完整结果的导航意图：A 前缀内能安全走就走；边界未知留给完整落地回绕。
        if let Some(next) = self.find.pending_nav {
            if self.find.matches.is_empty() {
                if complete {
                    self.find.pending_nav = None;
                }
            } else if complete {
                self.find.pending_nav = None;
                let _ = self.find_nav_attempt(next, true, cx);
            } else {
                // 部分前缀安全判定：Next 找到前缀内锚后候选即全局最近（前缀升序最早）；
                // Prev 仅当原 selection 位于前缀覆盖范围内（selection.start ≤ 前缀末匹配
                // end）才安全——否则未知匹配可能落在前缀尾与 selection 之间，须等 B。
                let safe = next || self.find_partial_prev_safe();
                if safe && self.find_nav_attempt(next, false, cx) {
                    self.find.pending_nav = None;
                }
            }
        }
    }

    /// 起一轮**大档后台 find 扫描**单飞循环（镜像 `refresh_fold_brackets` 的同款姿势），
    /// **rope chunk 零拷贝整档扫**（终态架构 P1，2026-12-05：[`find::scan_contiguous_rope`]
    /// 直接扫 rope 既有 chunk，替代物化整档 `Arc<String>` 再扫——134MB×N 拷贝与物化
    /// 延迟一并消失，消旧逐行 ropey B-tree 下降税——126MB/3.29M 行 debug ≈26s→秒级）：
    ///
    /// - **零拷贝 + 无全档缓存**：快照 `buffer.text()`（Arc<Rope> 廉价克隆），在其 chunk
    ///   上扫描；行数 `buffer.line_count()` O(1)；仅「含 s/k 的忽略大小写 ASCII 字面量」
    ///   触发一次惰性 `rope_no_special_fold` 探针（memo 键 `(id, version)`，编辑/换文档
    ///   失效）；每次 query 不再物化/持有整份文本；
    /// - **常见词两阶段观感**：阶段 1 后台单遍扫集满 cap 即回主线程落地「i/200+」（毫秒
    ///   可见），阶段 2 从停点按字节分块续扫到 EOF **收集剩余全部匹配 + 精确 total/桶**
    ///   （每块回主线程查代际，可及时响应新词），扫到 EOF 后 `land_detailed` **完整落地**
    ///   ——全量 matches 整体替换 → 导航放开全部 N（F3/Enter 可遍历到第 N 处，对齐 VS Code）；
    ///   全量收集有 [`config::limits::FIND_FULL_COLLECT_MAX_MATCHES`] 护栏，超限优雅降级
    ///   为「前 200 导航 + 精确 total/桶」（count-only）；
    /// - **稀有词**：命中 < cap → 阶段 1 即扫到 EOF，一次性 `land_detailed`
    ///   （matches + 精确 total + 桶画像）；
    /// - **字节恒等**：字面量走块内 memmem/ByteFold、跨块接缝窗口；正则走逐 `\n` 段跨块
    ///   装配（保 `^`/`$`/`[^…]` 行语义）——两条路径均与逐行/整档连续逐字节一致（#[test]
    ///   三方恒等 `contiguous_byte_identical_to_line_scan` / `rope_three_way_identity_*` 护）。
    ///
    /// 不变式（沿用现有机制）：
    /// - **代际合并**：任一落地前 `find.scan_epoch` 已变（改词/编辑/关条）→ 旧结果
    ///   **不落地**、用最新快照重跑（只服务最新 query）；在途时改词 → 旧 B 不落地、
    ///   已展示的旧结果**保留直到新结果到达**（避免闪空）；
    /// - **单飞** `find_async_inflight`：连续输入不堆积后台任务；句柄 `.detach()` 幂等、
    ///   随实体 drop 取消，无泄漏；
    /// - **关条守卫**：`close_bar` 不清 `scan_epoch`，落地前须 `open || visible` 复核，
    ///   防 Esc/× 关条后残留扫描拉起幽灵高亮（K26 同类竞态，镜像防抖关条守卫）。
    fn start_find_background(&mut self, trace: bool, cx: &mut Context<Self>) {
        if self.find_async_inflight {
            return; // 已有循环在跑：其末尾会因 epoch 已变用最新快照重跑一轮。
        }
        self.find_async_inflight = true;
        // 阶段 2（补精确 total/桶）的字节分块大小：控制在「一块后台扫 ≈ 数十~上百毫秒」，
        // 块间回主线程查代际 → 新 query 在块间即可打断（126MB ≈ 8 个检查点）。
        const B_CHUNK_BYTES: usize = 16 * 1024 * 1024;
        // 落地/检查的统一裁决：Rerun = 期间又变化 → 重跑；Finish = 本轮结束；Continue = 继续。
        enum Step {
            Rerun,
            Finish,
            Continue,
        }
        cx.spawn(async move |this, cx| {
            'outer: loop {
                // 快照：代际代号 + 查词/开关/版本/文档 id + rope Arc（廉价克隆）+
                // 行数（O(1)）+ 无 ſ/K memo。
                let snap = this.update(cx, |this, _| {
                    (
                        this.find.scan_epoch,
                        this.find.query.clone(),
                        this.find.regex,
                        this.find.case_sensitive,
                        this.find.whole_word,
                        this.buffer.version(),
                        this.buffer.id(),
                        this.buffer.text().clone(),
                        this.buffer.line_count(),
                        this.buffer.find_no_special_fold(),
                    )
                });
                let Ok((
                    epoch,
                    query,
                    regex,
                    case_sensitive,
                    whole_word,
                    ver,
                    doc_id,
                    rope,
                    doc_lines,
                    memo,
                )) = snap
                else {
                    return;
                };
                // 空查询（用户已清空）：无需后台扫，直接停跑在途任务（`find_scan_land`
                // 已在空路径同步落地空态；这里只负责结束单飞循环）。
                if query.is_empty() {
                    let _ = this.update(cx, |this, _| {
                        this.find_async_inflight = false;
                    });
                    return;
                }
                let doc_lines = doc_lines.max(1);
                let rope_len = rope.len();
                let cap = crate::editor::find::FIND_MATCH_CAP;
                let options = crate::editor::find::FindOptions {
                    regex,
                    case_sensitive,
                    whole_word,
                    cap: Some(cap),
                };
                // 「无 ſ/K」判据：仅 ByteFold 候选（含 s/k 的忽略大小写 ASCII 字面量）需要；
                // 惰性 memo 已随 Buffer 迁入内容实体（key = buffer.id + 写入时 version，版本
                // 推进自动失效），此处快照 `Option<bool>`；未命中则后台探针一次
                // （`rope_no_special_fold` 零拷贝、发现即早停），回写带 (id,version) 守卫防
                // 用旧内容探针结果以新版本号占领槽位。其余 matcher（ByteExact / regex /
                // 无 s/k 的 ByteFold）不消费该值，传 true 无影响。
                let needs_probe = crate::editor::find::needs_no_special_fold_probe(&query, options);
                let stage_a_started = trace.then(std::time::Instant::now);
                let no_special_fold = if needs_probe {
                    match memo {
                        Some(v) => v,
                        None => {
                            let value = cx
                                .background_executor()
                                .spawn({
                                    let rope = rope.clone();
                                    async move { crate::editor::find::rope_no_special_fold(&rope) }
                                })
                                .await;
                            let _ = this.update(cx, |this, _| {
                                if this.buffer.id() == doc_id && this.buffer.version() == ver {
                                    this.buffer.set_find_no_special_fold(value);
                                }
                            });
                            value
                        }
                    }
                } else {
                    true
                };

                // —— 阶段 1：rope chunk 零拷贝整档扫（collect 前 cap + 行/桶簿记；后台。
                // 收集上界 = 全量护栏（`collect_limit`），触顶行尾部也一并收集，杜绝
                // 「触顶行被整行计数但尾部未入 matches」——阶段 2 从触顶行之后续扫时
                // 不再缺尾部，全量收集才完整）——
                let part = {
                    let rope = rope.clone();
                    let query = query.clone();
                    cx.background_executor()
                        .spawn(async move {
                            crate::editor::find::scan_contiguous_rope_collect(
                                &rope,
                                &query,
                                options,
                                cap, // 触顶阈值（landing「i/200+」判定）
                                config::limits::FIND_FULL_COLLECT_MAX_MATCHES, // 收集上界 = 护栏
                                0,
                                0,
                                rope_len,
                                doc_lines,
                                crate::editor::find::FIND_BUCKETS,
                                no_special_fold,
                                true, // collect_matches
                                true, // stop_at_cap
                            )
                        })
                        .await
                };
                let stage_a_wait = stage_a_started.map(|t| t.elapsed());
                let step = this.update(cx, |this, cx| {
                    if epoch != this.find.scan_epoch
                        || this.buffer.version() != ver
                        || this.buffer.id() != doc_id
                    {
                        return Step::Rerun;
                    }
                    if !(this.find.open || this.find.visible) {
                        this.find_async_inflight = false;
                        return Step::Finish;
                    }
                    find_trace_begin(trace, "find_land", "path=async stage=A");
                    if let Some(d) = stage_a_wait {
                        crate::prof::add_absolute("find.async_scan", d);
                    }
                    if part.at_cap {
                        // 常见词命中超 cap：先落地「i/200+」（毫秒可见），精确 total/桶
                        // 由阶段 2 扫到 EOF 后 `land_detailed` 升级。**只落前 cap 个**——
                        // 触顶行本身命中 >200 时 `part.matches` 已按收集上界（护栏
                        // `collect_limit`）收满触顶行尾部（可达 500k）：整体落地会让
                        // `matches.len()` 破 cap 而 status 硬编码「i/200+」、step 回绕于
                        // matches.len()（与「200+」语义不一致）。`take(cap)` 使 status/
                        // 导航一致地限前 200；**全量 `part.matches` 仍保留在 `part`** 供
                        // 阶段 2 全量/降级落地（见下 `all_matches = part.matches.clone()`）。
                        let stage_a_front = part
                            .matches
                            .iter()
                            .take(cap)
                            .cloned()
                            .collect::<Vec<_>>();
                        let t_land = trace.then(std::time::Instant::now);
                        this.find
                            .land(ver, query.clone(), stage_a_front, true, false);
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        // 阶段 A 前缀落地：按落点意图（MoveAfter/Inspect/Keep）处理；
                        // 找到候选则转 Keep（B 只更新 total/匹配、不回跳），无候选挂 pending。
                        this.find_apply_landing(false, cx);
                        cx.notify();
                    } else {
                        // 稀有词：阶段 1 已扫到 EOF → 一次性落地完整结果。**同款护栏裁决**
                        // （镜像阶段 2 的 `collect_all`）：正则 + 末行无尾换行等场景下
                        // `at_cap` 不会在阶段 1 置位（cap 首个越过发生在无 `\n` 尾行、走
                        // 正则逐行尾处理、整行计数后不判 cap），但 `collect_limit` 已把
                        // `part.matches` 截断到护栏（500k）而 `part.total` 继续计到
                        // >护栏——直接全量落地会 status「i/600000」而 step 回绕于
                        // matches.len()=500k、末 10 万不可达，绕过「降级前 200」声明。
                        // 与阶段 2 同条件：`total > 护栏` → 降级 `take(cap)`（count-only：
                        // 前 200 导航 + 精确 total/桶）；否则全量落地。
                        let collect_all =
                            part.total <= config::limits::FIND_FULL_COLLECT_MAX_MATCHES;
                        let degraded_matches = part
                            .matches
                            .iter()
                            .take(cap)
                            .cloned()
                            .collect::<Vec<_>>();
                        let t_land = trace.then(std::time::Instant::now);
                        this.find.land_detailed(
                            ver,
                            query.clone(),
                            if collect_all {
                                part.matches.clone() // 全量：matches.len()=N，全量导航
                            } else {
                                degraded_matches // 降级：前 200 导航 + 精确 total/桶
                            },
                            part.total > cap,
                            part.total,
                            part.buckets.clone(),
                            doc_lines,
                            false,
                        );
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        this.find_async_inflight = false;
                        this.find_apply_landing(true, cx);
                        cx.notify();
                        return Step::Finish;
                    }
                    Step::Continue
                });
                let step = step.unwrap_or(Step::Finish);
                match step {
                    Step::Rerun => continue 'outer,
                    Step::Finish => return,
                    Step::Continue => {}
                }

                // —— 阶段 2：从阶段 1 停点续扫到 EOF（**收集剩余全部匹配** + 精确
                // total/桶；按字节分块，每块回主线程查代际 + 关条守卫 —— 新 query 可在
                // 块间打断）。全量收集有 [`config::limits::FIND_FULL_COLLECT_MAX_MATCHES`]
                // 护栏：每块只收「余下预算」个匹配（`scan_contiguous_rope` 的 cap 即预算，
                // 收满只停收集、仍续计 total/桶），扫到 EOF 后按「精确 total 是否超护栏」
                // 二选一落地（见下）——
                let mut all_matches = part.matches.clone(); // A 前 cap 命中 + B 收集的并集
                let mut total = part.total;
                let mut buckets = part.buckets.clone();
                let mut next_byte = part.next_byte;
                let mut next_row = part.next_row;
                let mut phase_b_wait = std::time::Duration::ZERO;
                loop {
                    if next_byte >= rope_len {
                        break;
                    }
                    let to = (next_byte + B_CHUNK_BYTES).min(rope_len);
                    // 剩余收集预算 = 护栏 − 已收集；预算耗尽（病态词）→ 后续块只计不收集。
                    let remaining =
                        config::limits::FIND_FULL_COLLECT_MAX_MATCHES
                            .saturating_sub(all_matches.len());
                    let collect = remaining > 0;
                    let seg_started = trace.then(std::time::Instant::now);
                    let seg = {
                        let rope = rope.clone();
                        let query = query.clone();
                        cx.background_executor()
                            .spawn(async move {
                                crate::editor::find::scan_contiguous_rope(
                                    &rope,
                                    &query,
                                    options,
                                    if collect { remaining } else { 0 },
                                    next_byte,
                                    next_row,
                                    to,
                                    doc_lines,
                                    crate::editor::find::FIND_BUCKETS,
                                    no_special_fold,
                                    collect, // 收集剩余全部匹配（预算内）；耗尽后只计 total/桶
                                    false,   // stop_at_cap：全扫本段
                                )
                            })
                            .await
                    };
                    if let Some(t) = seg_started {
                        phase_b_wait += t.elapsed();
                    }
                    all_matches.extend(seg.matches); // 预算用尽时 seg.matches 为空（只计不收集）
                    total += seg.total;
                    for (i, &v) in seg.buckets.iter().enumerate() {
                        buckets[i] += v;
                    }
                    next_byte = seg.next_byte;
                    next_row = seg.next_row;
                    let st = this
                        .update(cx, |this, _cx| {
                            if epoch != this.find.scan_epoch
                                || this.buffer.version() != ver
                                || this.buffer.id() != doc_id
                            {
                                return Step::Rerun;
                            }
                            if !(this.find.open || this.find.visible) {
                                this.find_async_inflight = false;
                                return Step::Finish;
                            }
                            Step::Continue
                        })
                        .unwrap_or(Step::Finish);
                    match st {
                        Step::Rerun => continue 'outer,
                        Step::Finish => return,
                        Step::Continue => {}
                    }
                }
                // 扫到 EOF → 落地最终结果（代际+关条守卫后提交）——
                // - 精确 total ≤ 护栏 → **完整落地**：`land_detailed` 以「A+B 全量 matches」
                //   整体替换 matches → `matches.len()` = N、导航 wrap 上限自动 = N
                //   （F3/Enter 可遍历到第 N 处，>200 不再截断）+ 精确 total/桶；
                // - total > 护栏（病态高频词）→ **优雅降级**：只传阶段 A 前 200 个 +
                //   精确 total/桶（count-only，同上轮实现），不收集全量 → 不撑爆内存。
                let fin = this
                    .update(cx, |this, cx| {
                        if epoch != this.find.scan_epoch
                            || this.buffer.version() != ver
                            || this.buffer.id() != doc_id
                        {
                            return Step::Rerun;
                        }
                        if !(this.find.open || this.find.visible) {
                            this.find_async_inflight = false;
                            return Step::Finish;
                        }
                        find_trace_begin(trace, "find_land", "path=async stage=B");
                        if trace {
                            crate::prof::add_absolute("find.async_scan", phase_b_wait);
                        }
                        let collect_all =
                            total <= config::limits::FIND_FULL_COLLECT_MAX_MATCHES;
                        // 降级分支截断回「前 cap 个」（阶段 A 已含触顶行尾部 >cap，见
                        // `scan_contiguous_rope_collect` 的 collect_limit）：导航保持前 200。
                        let degraded_matches = part
                            .matches
                            .iter()
                            .take(cap)
                            .cloned()
                            .collect::<Vec<_>>();
                        let t_land = trace.then(std::time::Instant::now);
                        this.find.land_detailed(
                            ver,
                            query.clone(),
                            if collect_all {
                                all_matches // 全量：matches.len()=N → 导航放开全部
                            } else {
                                degraded_matches // 降级：前 200 导航 + 精确 total/桶
                            },
                            total > cap,
                            total,
                            buckets,
                            doc_lines,
                            false,
                        );
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        this.find_async_inflight = false;
                        // 阶段 B 完整落地：按 Keep 保留已选 current/选区/滚动；若 A 无候选
                        // 挂有 pending_land/pending_nav 则在此解决（完整回绕/首匹配定位）。
                        this.find_apply_landing(true, cx);
                        cx.notify();
                        Step::Finish
                    })
                    .unwrap_or(Step::Finish);
                match fin {
                    Step::Rerun => continue 'outer,
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// 导航前保证匹配表新鲜：编辑/换词/关条后按 `(版本, 词)` 失效重扫。
    /// 大档后台扫描在途且匹配表已非本查询（旧词/旧版本）：**不导航也不重复起扫**
    /// （避免每键 F3 误触发新一轮全档扫描；后台落地后自会替换）——此时 matches 是上个
    /// 查询/旧版本命中的旧位置，继续 `step` 会让光标跳去与当前查询无关的行（大档扫描秒级、
    /// 窗口宽，这是可见的位置错误导航）。只能在本查询匹配表仍新鲜时沿用（同查询重扫在途
    /// = 位置仍可用）。首次搜索 matches 空 → `find::step` 天然 no-op，不受影响。
    fn ensure_find_fresh(&mut self, cx: &mut Context<Self>) {
        // 先绑定当前文档身份再判新鲜度（换文档后旧文档匹配表不得被当新鲜）。
        self.find.doc_id = self.buffer.id();
        let ver = self.buffer.version();
        let q = self.find.query.clone();
        let fresh = self.find.fresh_for(ver, &q);
        if self.find_async_inflight && !fresh {
            return;
        }
        if !fresh || !self.find.visible {
            // 重扫只做 Inspect/Keep：不得先选一个匹配（否则 F3/单替换会多跳一格）。
            self.find.land_intent = FindLandIntent::Inspect;
            self.find.pending_nav = None;
            self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
            self.find_scan_land(cx);
        }
    }

    /// F3 / Shift+F3 / Enter（find 条内）统一导航：以当前 selection 为锚找下一个/上一个，
    /// 选中完整匹配，仅目标在视口外才滚动；已 settled 才在边界回绕。
    pub(super) fn find_step(&mut self, next: bool, cx: &mut Context<Self>) {
        // 无查询词（从未查找过）→ 不动作。
        if self.find.query.is_empty() {
            return;
        }
        self.ensure_find_fresh(cx);
        // 用户导航（成功选到目标 / 挂起 pending_nav / 无可用匹配）一律清掉旧的阶段 A
        // 落地意图：防 B 落地执行旧 MoveAfter/Inspect 覆盖本次导航结果。
        self.find.pending_land = None;
        let ver = self.buffer.version();
        let matches_usable = !self.find.matches.is_empty()
            && self.find.matches_current(ver)
            && !self.find.dirty;
        if !matches_usable {
            // 无可用匹配：完整零匹配 → 不动作；在途/部分空 → 记 pending_nav 等落地。
            let settled_empty = self.find.matches.is_empty()
                && self.find.matches_current(ver)
                && self.find.is_settled();
            if settled_empty {
                self.find.pending_nav = None;
            } else {
                self.find.pending_nav = Some(next);
            }
            cx.notify();
            return;
        }
        let settled = self.find.is_settled();
        if !settled && !next && !self.find_partial_prev_safe() {
            // 阶段 A 前缀覆盖不到选区（选区已在已知前缀末匹配之后）：未知匹配可能落在
            // 前缀尾与选区之间，直接 prev_before 会错误回跳前缀末匹配 → 挂起等 B 从
            // 原 selection 解出真正上一匹配（同 find_apply_landing 的部分安全门）。
            self.find.pending_nav = Some(false);
            cx.notify();
            return;
        }
        if self.find_nav_attempt(next, settled, cx) {
            self.find.pending_nav = None;
        } else if !settled {
            self.find.pending_nav = Some(next);
        } else {
            self.find.pending_nav = None;
        }
        cx.notify();
    }

    /// find 卡片按钮是否可用：上一项/下一项需「有查询词 + 有匹配」；关闭恒可用。
    pub(super) fn find_btn_enabled(&self, btn: FindBtn) -> bool {
        match btn {
            FindBtn::Prev | FindBtn::Next => {
                !self.find.query.is_empty() && !self.find.matches.is_empty()
            }
            FindBtn::Close => true,
        }
    }

    /// find 卡片按钮点击：上一项/下一项/关闭即 Shift+Enter/Enter/Esc 的鼠标等价通道。
    /// 禁态（0 匹配 / 无查询）不动作不崩；导航后回焦输入框（连续查找不丢输入），
    /// 关闭则由 `close_find` 把焦点还编辑器。
    pub(super) fn find_btn_clicked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        btn: FindBtn,
    ) {
        match btn {
            FindBtn::Prev => {
                if self.find_btn_enabled(FindBtn::Prev) {
                    self.find_step(false, cx);
                }
            }
            FindBtn::Next => {
                if self.find_btn_enabled(FindBtn::Next) {
                    self.find_step(true, cx);
                }
            }
            FindBtn::Close => {
                self.close_find(window, cx);
                return;
            }
        }
        if self.find.open
            && let Some(input) = self.find_input.clone()
        {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    // -----------------------------------------------------------------
    // 开关 + 替换（slice B）
    // -----------------------------------------------------------------

    /// 正则开关：翻转 + 立即重扫（开关变 → `fresh_for` 判失效重算，高亮/计数即刻刷新，
    /// 不必等防抖）。默认关（字面量匹配，与历史一致）。
    pub(super) fn find_apply_regex_toggle(&mut self, cx: &mut Context<Self>) {
        self.find.regex = !self.find.regex;
        self.find_begin_user_query();
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 大小写开关：翻转 + 立即重扫（同上）。默认关 = 忽略大小写（与历史一致）。
    pub(super) fn find_apply_case_toggle(&mut self, cx: &mut Context<Self>) {
        self.find.case_sensitive = !self.find.case_sensitive;
        self.find_begin_user_query();
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 整词开关：翻转 + 立即重扫（同上）。默认关 = 子串匹配（与历史一致）；
    /// 开 = 命中需为整词（对齐 Monaco `isValidMatch` 词边界，字面量与正则同源）。
    pub(super) fn find_apply_whole_word_toggle(&mut self, cx: &mut Context<Self>) {
        self.find.whole_word = !self.find.whole_word;
        self.find_begin_user_query();
        self.find_scan_land(cx);
        cx.notify();
    }

    /// find 卡片开关点击：正则/大小写/整词翻转 + 立即重扫；点击后回焦查询输入框（连续查找
    /// 不丢输入）。禁态（条未开）不会渲染，无守卫必要。
    pub(super) fn find_toggle_clicked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        btn: FindToggle,
    ) {
        match btn {
            FindToggle::Regex => self.find_apply_regex_toggle(cx),
            FindToggle::Case => self.find_apply_case_toggle(cx),
            FindToggle::WholeWord => self.find_apply_whole_word_toggle(cx),
        }
        if self.find.open
            && let Some(input) = self.find_input.clone()
        {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    /// 替换相关按钮是否可用（渲染置灰 + 点击守卫共用）：**只读或空查询 → 禁用**；
    /// 0 匹配时仍可用、点击走 no-op（见 `find_replace_current` 的 0 匹配早退）。高亮
    /// 路径维持 `FIND_MATCH_CAP` 上限，与「全部替换 cap=None」互不影响。
    pub(super) fn find_replace_allowed(&self) -> bool {
        !self.readonly && !self.find.query.is_empty()
    }

    /// 替换行是否渲染（Ctrl+H 展开且非只读）：只读时整行与折叠箭头隐藏（不是只禁用）。
    /// 注意不要用 `find_replace_allowed()`（其含空查询禁用语义）决定可见性——否则
    /// Ctrl+H 空查询时替换行会消失（VSCode 展开态与查询无关）。
    pub(super) fn find_replace_row_visible(&self) -> bool {
        self.find.replace_revealed() && !self.readonly
    }

    /// 折叠箭头点击（`find-toggle-replace-btn`）：翻转展开态；从 replace 聚焦点击收起时
    /// 焦点回 find 输入框（S3）；只读不动作且箭头本就隐藏。
    pub(super) fn find_toggle_replace_clicked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.readonly {
            return;
        }
        let replace_focused = self
            .find_replace
            .as_ref()
            .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window));
        let revealed = self.find.toggle_replace_revealed();
        if !revealed && replace_focused {
            self.focus_find_input(window, cx);
        }
        cx.notify();
    }

    /// 单处「替换」就绪：匹配表须当前版本新鲜且已 settled（完整/降级终态），才能按
    /// 当前 selection 安全算 nextMatch；Partial 前缀/脏表/在途不用旧匹配乱选（no-op）。
    /// 与「全部替换」分开：ReplaceAll 不依赖 complete（render 仍按 matches 非空）。
    pub(super) fn find_replace_current_ready(&self) -> bool {
        self.find_replace_allowed()
            && !self.find.matches.is_empty()
            && self.find.matches_current(self.buffer.version())
            && self.find.is_settled()
    }

    /// 静默恢复替换后的选区（方向保持：anchor/head 分别落回；先夹到缓冲边界并下取整
    /// 字符边界）；不滚动、不 reveal（视口由调用方另外恢复）。
    pub(super) fn restore_replace_selection_silent(&mut self, anchor: usize, head: usize) {
        let a = self.buffer.clip(anchor);
        let h = self.buffer.clip(head);
        let (a, h) = {
            let text = self.buffer.text();
            (text.floor_char_boundary(a), text.floor_char_boundary(h))
        };
        self.selection = crate::editor::Selection::from_range(a, h);
        self.undo.set_cooperative(false);
        self.caret.kick();
    }

    /// find 卡片「替换 / 全部替换」按钮点击：单处 = 替换当前命中并前进；全部 = 全量
    /// 替换（一个撤销单元）。禁态（只读/空查询）不动作；0 匹配 no-op。点击后回焦查询
    /// 输入框（连续替换不丢输入）。
    pub(super) fn find_replace_clicked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        all: bool,
    ) {
        if !self.find_replace_allowed() {
            return;
        }
        if all {
            self.find_replace_all(cx);
        } else {
            self.find_replace_current(cx);
        }
        if self.find.open
            && let Some(input) = self.find_input.clone()
        {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
    }

    /// Ctrl+Shift+H：全部替换（仅 find 条打开时有效；条未开 = no-op，防误伤当前文档）。
    /// 键位选择：Enter/Shift+Enter 已被输入框收敛为导航（Submit），Ctrl+Enter/Alt+Enter
    /// 亦被输入框当普通 Enter 吞掉（ui/input.rs on_key_down 按 key 匹配不分修饰键）——
    /// 为避免动共享输入组件，全部替换走「条未开也冒泡可达」的 Ctrl+Shift+H 非冲突和弦。
    pub(super) fn find_replace_all_shortcut(&mut self, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        self.find_replace_all(cx);
    }

    /// 单处替换（对齐 VSCode `findModel.replace`）：先按当前 selection 取 `nextMatch`
    /// （首个 `start >= selection.start`，不 wrap；匹配表须 settled/新鲜，否则 no-op）。
    /// - selection 范围 ≠ nextMatch：**只静默选中 nextMatch** + 仅视口外 reveal，不改文本，
    ///   `start_position = selection.head()`；
    /// - selection 范围 == nextMatch：一笔 Atomic 编辑替换 → 恢复替换前视口（不跳顶）→
    ///   以 `MoveAfter { anchor = selection.start + repl.len }` 重扫（完整/settled 无候选
    ///   才回绕首匹配；Partial 挂 pending 等 B；Degraded 不回绕；仅视口外 reveal）。
    pub(super) fn find_replace_current(&mut self, cx: &mut Context<Self>) {
        if !self.find_replace_current_ready() {
            return;
        }
        let selection = self.selection;
        let sel_range = selection.range();
        // VSCode `model.findNextMatch` 在搜索范围末后回绕首匹配（selection 在末匹配之后
        // 仍先选中首匹配，不 no-op）。
        let Some(next_idx) = move_after(&self.find.matches, sel_range.start, true) else {
            return;
        };
        let Some(next_match) = self.find.matches.get(next_idx).cloned() else {
            return;
        };
        if sel_range != next_match {
            // VSCode：未整匹配选中 → 只选中下一匹配，起点更新为原选区活动端。
            self.find.current = Some(next_idx);
            self.find_select_match_silent(next_match.clone(), cx);
            self.reveal_find_match(next_match);
            self.find.set_start_position(selection.head());
            cx.notify();
            return;
        }
        let repl = self.find_replace_text.clone();
        let anchor = next_match.start + repl.len();
        // insert_edit 会 place(replace尾) 并 reveal_caret（大档/远端会跳顶）→ 先捕获
        // 视口顶内容锚（逻辑行/段/偏移）与横向位置。
        let top_anchor = self.capture_replace_top_anchor();
        let saved_hscroll = self.hscroll_cols;
        let single = [next_match.clone()];
        self.insert_edit(next_match, &repl, EditIntent::Atomic, cx);
        // 恢复映射后的选区 + 按新 fold/wrap 表恢复视口内容锚，避免 reveal_caret 的副作用
        // 把视口拉走；旧像素坐标在跨折叠/改行数/段表重置后会指向另一逻辑行。
        let (mapped_anchor, mapped_head) = map_replace_selection(&single, repl.len(), selection);
        self.restore_replace_selection_silent(mapped_anchor, mapped_head);
        self.restore_replace_top_anchor(top_anchor, &single, repl.len());
        self.set_hscroll(saved_hscroll);
        // 重扫意图：从替换尾锚向后找下一匹配。先推进 scan_epoch 丢弃 insert_edit 内
        // `find_edit_invalidate` 排的 200ms Inspect 防抖，再起扫（bump 在新扫描快照前，
        // 避免尾部 epoch++ 把刚启动的异步扫描作废）。
        self.find.set_start_position(anchor);
        self.find.land_intent = FindLandIntent::MoveAfter { anchor };
        self.find.pending_land = None;
        self.find.pending_nav = None;
        self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 全部替换：以 **cap=None** 取全文升序非重叠匹配，整批替换为替换串。
    /// 整批 = 首匹配起点 → 末匹配终点的**单笔**编辑（单撤销单元，一次 undo 全恢复），
    /// 完成后重扫（版本已变，`fresh_for` 自失效）。只读 / 空查询 / 0 匹配 → no-op。
    ///
    /// **大档后台化**：替换应用远比检索重（检索同步全扫毫秒级、替换应用是 `replace_region`
    /// 两次全档行扫 ≈3-4s），故「全部替换」独立走更低的 [`config::limits::REPLACE_ALL_ASYNC_MIN_LINES`]
    /// 门槛（默认 20k 行）——文档行数**超过**它时，把整链（匹配扫描 + 替换产物构建 +
    /// undo 文本）移到后台线程（复用 [`Self::start_find_background`] 的 scan_epoch 代际
    /// + 单飞 + rope 零拷贝设施，见 [`Self::start_replace_all_background`]），完成后
    /// 主线程单笔 O(1) 整树交换提交；小档（≤ 门槛）保持**同步**路径（文本替换逐字节不变）。
    /// 两路均对齐 VSCode `replaceAll`：commit 时映射选区（方向保持）+ 恢复原视口（不
    /// reveal/不跳顶），重扫用 Inspect 仅重算 current（不选匹配、不滚动）。
    pub(super) fn find_replace_all(&mut self, cx: &mut Context<Self>) {
        if self.readonly || self.find.query.is_empty() {
            return;
        }
        // 全部替换 → 应用远比检索重：独立低门槛（默认 20k 行），越过即后台整链。
        if self.buffer.line_count() > config::limits::REPLACE_ALL_ASYNC_MIN_LINES {
            self.start_replace_all_background(cx);
            return;
        }
        // —— 小档同步路径（与历史逐字节一致，零回归）——
        let query = self.find.query.clone();
        let repl = self.find_replace_text.clone();
        let options = crate::editor::find::FindOptions {
            regex: self.find.regex,
            case_sensitive: self.find.case_sensitive,
            whole_word: self.find.whole_word,
            cap: None, // 全部替换不受 FIND_MATCH_CAP 上限约束
        };
        let no_special_fold = self.resolve_find_no_special_fold(&query, options);
        let (matches, _capped) = crate::editor::find::compute_matches_with_no_special_fold(
            &self.buffer,
            &query,
            options,
            no_special_fold,
        );
        if matches.is_empty() {
            return; // 0 匹配 → no-op
        }
        // 替换前选区（方向保持）与视口内容锚：commit 后静默恢复映射选区 + 按新 fold/wrap
        // 表恢复内容锚（不用旧 px——跨折叠/改行数后旧 px 指向另一逻辑行）。
        let before_sel = self.selection;
        let top_anchor = self.capture_replace_top_anchor();
        let saved_hscroll = self.hscroll_cols;
        let (mapped_anchor, mapped_head) = map_replace_selection(&matches, repl.len(), before_sel);
        // 拼接首匹配起点 → 末匹配终点的「替换后文本」：匹配间原文保留（非重叠升序，
        // 与 `apply_replaces` 的后→前逐 hunk 等价，但单笔编辑 = 单撤销单元）。
        let first = matches[0].start;
        let last = matches[matches.len() - 1].end;
        let mut new_span = String::new();
        let mut prev = first;
        for m in &matches {
            new_span.push_str(&self.buffer.text_in_range(prev..m.start));
            new_span.push_str(&repl);
            prev = m.end;
        }
        new_span.push_str(&self.buffer.text_in_range(prev..last));
        // 编辑主链（单撤销单元）；insert_edit 会把光标放到 span 末并 reveal_caret。
        self.insert_edit(first..last, &new_span, EditIntent::Atomic, cx);
        // 静默恢复映射后的选区（方向保持）+ 原视口；不 reveal 顶部。
        self.restore_replace_selection_silent(mapped_anchor, mapped_head);
        // 单撤销单元立即入栈（after = 映射后选区，undo 恢复 before、redo 恢复映射态）。
        self.undo
            .commit((self.selection.anchor, self.selection.head));
        self.restore_replace_top_anchor(top_anchor, &matches, repl.len());
        self.set_hscroll(saved_hscroll);
        self.sync_find_anchor_from_selection();
        // 替换后重扫按 Inspect（只重算 current，不选匹配/不滚动/不 focus_first）。
        // 先推进 scan_epoch 丢弃 insert_edit 内 find_edit_invalidate 排的防抖，再起扫。
        self.find.land_intent = FindLandIntent::Inspect;
        self.find.pending_land = None;
        self.find.pending_nav = None;
        self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 大档「全部替换」后台化：把匹配扫描（重）移到**后台线程**，完成后在**主线程**
    /// 单笔 Atomic 应用并刷新（轻）。复用 [`Self::start_find_background`] 的设施：
    ///
    /// - **快照**：代际代号 + 查词/替换串/开关/版本/文档 id + rope Arc（廉价克隆）+
    ///   行数 + ſ/K memo（镜像 `start_find_background`：需要时才后台探针一次、
    ///   带 (buffer id, version) 守卫回写，防旧内容占领槽位）；
    /// - **后台**：[`find::scan_contiguous_rope`] 以 `cap=usize::MAX` + `stop_at_cap=false`
    ///   **全量收集全部命中**（cap=None 语义，不受 [`FIND_MATCH_CAP`] 上限约束）；
    ///   命中集合与同步小档路径 `compute_matches_with(cap: None)` 一致
    ///   （`rope_three_way_identity_*` 三方恒等护，逐字节不破）；
    /// - **应用守卫（代际）**：落地前校验 `scan_epoch`（扫描期间编辑/改词已变）、
    ///   buffer 版本 + 文档 id（切文档/编辑双保险）、`open || visible`（关条）——
    ///   任一变化 → 旧结果作废**不应用**（无半套；用户可重按）。先解单飞再守卫
    ///   （成败都复位，防单飞标记泄漏）；
    /// - **应用**：主线程换装（commit 时捕获并映射选区/视口，不 reveal）→ 推进
    ///   `scan_epoch` 丢 `find_edit_invalidate` 排的防抖 → `find_scan_land`（Inspect）；
    /// - **单飞** `find_replace_all_inflight`：连续点击不堆积；句柄 `.detach()` 幂等、
    ///   随实体 drop 取消（`WeakEntity::update` 失败即退），无泄漏。
    fn start_replace_all_background(&mut self, cx: &mut Context<Self>) {
        if self.readonly || self.find_replace_all_inflight {
            return; // 只读禁落盘；已有循环在跑（单飞：连续点击不堆积）
        }
        self.find_replace_all_inflight = true;
        // 快照：代际代号 + 查词/替换串/开关/版本/文档 id + rope Arc + 行数 + memo。
        let epoch = self.find.scan_epoch;
        let query = self.find.query.clone();
        let repl = self.find_replace_text.clone();
        let regex = self.find.regex;
        let case_sensitive = self.find.case_sensitive;
        let whole_word = self.find.whole_word;
        let ver = self.buffer.version();
        let doc_id = self.buffer.id();
        let rope = self.buffer.text().clone();
        let doc_lines = self.buffer.line_count();
        let memo = self.buffer.find_no_special_fold();
        cx.spawn(async move |this, cx| {
            // 空查询（用户已清空）：结束单飞（不扫不应用），并通知复位「替换中…」按钮态。
            if query.is_empty() {
                let _ = this.update(cx, |this, cx| {
                    this.find_replace_all_inflight = false;
                    cx.notify();
                });
                return;
            }
            let rope_len = rope.len();
            let doc_lines = doc_lines.max(1);
            let options = crate::editor::find::FindOptions {
                regex,
                case_sensitive,
                whole_word,
                cap: None,
            };
            // 「无 ſ/K」memo（仅 ByteFold 候选需要；缺则后台探针一次带守卫回写）。
            let needs_probe = crate::editor::find::needs_no_special_fold_probe(&query, options);
            let no_special_fold = if needs_probe {
                match memo {
                    Some(v) => v,
                    None => {
                        let value = cx
                            .background_executor()
                            .spawn({
                                let rope = rope.clone();
                                async move { crate::editor::find::rope_no_special_fold(&rope) }
                            })
                            .await;
                        let _ = this.update(cx, |this, _| {
                            if this.buffer.id() == doc_id && this.buffer.version() == ver {
                                this.buffer.set_find_no_special_fold(value);
                            }
                        });
                        value
                    }
                }
            } else {
                true
            };
            // 后台全档扫：全量收集全部命中（cap=None ⇔ usize::MAX + 不早停）。
            let scan = {
                let rope = rope.clone();
                let query = query.clone();
                cx.background_executor()
                    .spawn(async move {
                        crate::editor::find::scan_contiguous_rope(
                            &rope,
                            &query,
                            options,
                            usize::MAX,
                            0,
                            0,
                            rope_len,
                            doc_lines,
                            crate::editor::find::FIND_BUCKETS,
                            no_special_fold,
                            true,  // collect_matches：全量收集
                            false, // stop_at_cap：扫到 EOF
                        )
                    })
                    .await
            };
            // 同词短路（[C4]）：字面量 + 大小写敏感 + 查词==替换串 → 每个命中必与替换串
            // 逐字节恒等 → 整档无变化，跳过整树交换与替换后重扫（免「为字面 no-op 再
            // background 整档重扫一轮」）。仅字面 + 大小写敏感可静态判定（不区分大小写
            // 时命中可能与原词大小写不同、正则时命中≠模式串，都不能断定无变化）。
            let noop_repl = !regex && case_sensitive && query == repl;
            // 后台装配替换产物（新全文 Rope + undo Edit 文本）：主线程 240k 命中 span
            // 拼接 ≈0.43s + undo old 文本拷贝 → 全部移后台（`build_replace_all_payload`）。
            // `None` = 0 匹配（与同步路径 no-op 一致）或同词短路（跳过提交）。
            let payload = cx
                .background_executor()
                .spawn({
                    let rope = rope.clone();
                    let repl = repl.clone();
                    let matches = scan.matches;
                    async move {
                        if noop_repl || matches.is_empty() {
                            return None;
                        }
                        Some(build_replace_all_payload(&rope, &matches, &repl))
                    }
                })
                .await;
            // 实体 drop（换 tab / 关档）→ `this.update` 失败 → 静默放弃（无泄漏）。
            let _ = this.update(cx, |this, cx| {
                // 先解单飞再守卫（成败都复位，防标记泄漏）。
                this.find_replace_all_inflight = false;
                // 后台构建期间宿主置只读（如加载锁）：旧结果不得越过只读门落盘。
                if this.readonly {
                    cx.notify();
                    return;
                }
                // 代际守卫：扫描期间编辑/改词（scan_epoch 已变）/切文档（id/版本）/关条
                // （open/visible）→ 旧结果作废不应用（buffer 字节已变，偏移不再有效，
                // 应用即错位/半套）。无任何半套中间态：要么全新、要么完全不应用。
                if epoch != this.find.scan_epoch {
                    return;
                }
                if this.buffer.id() != doc_id || this.buffer.version() != ver {
                    return;
                }
                if !(this.find.open || this.find.visible) {
                    return;
                }
                // 后台期间替换串被改写：派发时快照的旧替换串已非用户当前意图，拒绝落盘
                // （undo tx 尚未开始/无半套状态；用户可用新替换串重按）。
                if this.find_replace_text != repl {
                    cx.notify();
                    return;
                }
                let Some(payload) = payload else {
                    // 0 匹配 → no-op；或同词短路 → 整档无变化、跳过提交与重扫。与其他
                    // 复位路径（空查 :995 / 成功路径 :1107 后）一致：通知一次重绘，防
                    // 「替换中…」按钮态在 inflight 复位后滞留到下一次无关重绘。
                    cx.notify();
                    return;
                };
                // 主线程提交（毫秒级）：整树 Rope 交换（O(1)）+ 派生状态定向失效 +
                // 撤销记录安装（undo 文本已在后台备好，主线程零大拷贝）——替代原
                // `insert_edit(Atomic)` 的 `replace_region` 两次全档行扫（大档 ≈4.2s）。
                this.finish_replace_all_background(payload, cx);
                // 替换后重扫按 Inspect：只重算 current，不选匹配/不滚动/不 focus_first。
                // 先推进 scan_epoch（在单飞复位/代际守卫之后、新扫描快照之前）丢弃 finish
                // 内 find_edit_invalidate 排的 200ms 防抖，再起扫；不再在尾部 ++ 作废新扫描。
                this.find.land_intent = FindLandIntent::Inspect;
                this.find.pending_land = None;
                this.find.pending_nav = None;
                this.find.scan_epoch = this.find.scan_epoch.wrapping_add(1);
                this.find_scan_land(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// find 卡片按钮悬停入口（走通用目标 hover 状态机）。
    pub(super) fn find_btn_hover(&mut self, cx: &mut Context<Self>, btn: FindBtn, hovered: bool) {
        self.find_tip_hover(cx, FindTipTarget::Btn(btn), hovered);
    }

    /// find 卡片内嵌开关 chip 悬停入口（走通用目标 hover 状态机）。
    pub(super) fn find_toggle_hover(
        &mut self,
        cx: &mut Context<Self>,
        toggle: FindToggle,
        hovered: bool,
    ) {
        self.find_tip_hover(cx, FindTipTarget::Toggle(toggle), hovered);
    }

    /// find 卡片悬停：进入登记悬停目标 + 排一单「延迟显示提示」（到点仍悬停该目标
    /// 才 `shown`；换目标/移出后旧单到点自检丢弃）；移出立即清 hover + 隐藏提示。
    fn find_tip_hover(&mut self, cx: &mut Context<Self>, target: FindTipTarget, hovered: bool) {
        if hovered {
            if self.find_tip.hover != Some(target) {
                self.find_tip.hover = Some(target);
                self.find_tip.shown = false;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(FIND_TIP_DELAY_MS))
                        .await;
                    let _ = this.update(cx, |ed, cx| {
                        if ed.find_tip.hover == Some(target) {
                            ed.find_tip.shown = true;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        } else if self.find_tip.hover == Some(target) {
            self.find_tip.hover = None;
            self.find_tip.shown = false;
        }
        cx.notify();
    }

    /// 某逻辑行的查找高亮样式段（行本地字节区间 + 底色：当前命中用强调色、其余普通色）。
    pub(super) fn find_row_overlays(&self, logical: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut out = Vec::new();
        for (r, cur) in self.find.row_highlights(&self.buffer, logical) {
            out.push((
                r,
                HighlightStyle {
                    background_color: Some(if cur {
                        self.find_current_bg
                    } else {
                        self.find_match_bg
                    }),
                    ..Default::default()
                },
            ));
        }
        out
    }

    // —— 测试探针 ——
    // cfg(test) 探针面：拆 editor crate 后被 shell 测试跨 crate 消费，转无条件 pub。

    /// 替换行展开态（测试探针：Ctrl+F 折叠/Ctrl+H 展开/关闭复位断言）。
    #[cfg(test)]
    pub(crate) fn test_find_replace_revealed(&self) -> bool {
        self.find.replace_revealed()
    }

    /// 替换行实际渲染态（展开 ∧ 非只读）测试探针。
    #[cfg(test)]
    pub(crate) fn test_find_replace_row_visible(&self) -> bool {
        self.find_replace_row_visible()
    }

    /// 计数无匹配错误态（与 render 同谓词）测试探针。
    #[cfg(test)]
    pub(crate) fn test_find_no_match_error(&self) -> bool {
        self.find.is_no_match(self.buffer.version())
    }

    /// 查找状态快照 `(打开, 可见, 匹配数, 当前下标, 查询词)`（测试探针）。
    pub fn test_find_state(&self) -> (bool, bool, usize, Option<usize>, String) {
        (
            self.find.open,
            self.find.visible,
            self.find.matches.len(),
            self.find.current,
            self.find.query.clone(),
        )
    }

    /// 计数文案（测试探针：行为表断言「i/N / 无匹配 / i/N+ / 扫描中…」，按当前版本守卫）。
    pub fn test_find_status(&self) -> String {
        self.find.status(self.buffer.version())
    }

    /// 查找起点锚（测试探针：替换/选区对齐 `start_position` 语义断言）。
    #[cfg(test)]
    pub(crate) fn test_find_start_position(&self) -> Option<usize> {
        self.find.start_position()
    }

    /// 匹配表（全文字节区间；测试探针：「高亮全部匹配」断言用）。
    pub fn test_find_matches(&self) -> Vec<std::ops::Range<usize>> {
        self.find.matches.clone()
    }

    /// 全档精确命中总数（`None` = 小档同步未全扫；`Some(n)` = 大档后台全扫，测试
    /// 探针：需求「status 精确」）。
    pub fn test_find_total(&self) -> Option<usize> {
        self.find.total
    }

    /// 全档桶密度画像 `(buckets, bucket_lines)`（大档后台全扫产；小档恒空。测试探针：
    /// 概览标尺覆盖全档密度断言）。
    pub fn test_find_buckets(&self) -> (Vec<u32>, usize) {
        (self.find.buckets.clone(), self.find.bucket_lines)
    }

    /// 当前命中的字节区间（`None` = 无匹配/未定位；测试探针）。
    pub fn test_find_current_range(&self) -> Option<std::ops::Range<usize>> {
        self.find
            .current
            .and_then(|i| self.find.matches.get(i))
            .cloned()
    }

    /// find 输入框实体（测试探针：驱动输入/断言焦点）。
    pub fn test_find_input(&self) -> Option<&gpui::Entity<ui::input::InputState>> {
        self.find_input.as_ref()
    }

    /// find 卡片按钮悬停提示快照 `(悬停按钮, 是否已显示)`（测试探针：hover 显隐断言）。
    /// 悬停目标为 toggle 时返回 `None`（保持既有按钮探针兼容）。
    pub(crate) fn test_find_tip_state(&self) -> Option<(FindBtn, bool)> {
        match self.find_tip.hover {
            Some(FindTipTarget::Btn(btn)) => Some((btn, self.find_tip.shown)),
            _ => None,
        }
    }

    /// find 卡片开关 chip 悬停提示快照（测试探针：悬停该 toggle 时返回 `Some(shown)`）。
    pub(crate) fn test_find_toggle_tip_state(&self, toggle: FindToggle) -> Option<bool> {
        if self.find_tip.hover == Some(FindTipTarget::Toggle(toggle)) {
            Some(self.find_tip.shown)
        } else {
            None
        }
    }

    /// 当前已显示提示的文案（测试探针：hover tip 文案断言；未显示/延迟未到返回 `None`）。
    pub(crate) fn test_find_tip_label(&self) -> Option<&'static str> {
        self.find_tip.shown_target().map(|t| t.tip_label())
    }

    /// 同步走一次「防抖到期重扫」落地（测试探针：fake 执行器不轮询定时 spawn，
    /// 测试需确定性驱动重算路径；与 `test_scan_sync_land` 同姿势）。
    pub fn test_find_scan_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        self.find_scan_land(cx);
    }

    /// 正则开关快照（测试探针：判别式断言）。
    pub(crate) fn test_find_regex(&self) -> bool {
        self.find.regex
    }

    /// 大小写开关快照（测试探针：判别式断言）。
    pub(crate) fn test_find_case_sensitive(&self) -> bool {
        self.find.case_sensitive
    }

    /// 整词开关快照（测试探针：判别式断言）。
    pub(crate) fn test_find_whole_word(&self) -> bool {
        self.find.whole_word
    }

    /// 同步翻转正则开关（测试探针：确定性驱动开关路径，等价开关点击）。
    pub(crate) fn test_find_toggle_regex(&mut self, cx: &mut Context<Self>) {
        self.find_apply_regex_toggle(cx);
    }

    /// 同步翻转大小写开关（测试探针：等价开关点击）。
    pub(crate) fn test_find_toggle_case(&mut self, cx: &mut Context<Self>) {
        self.find_apply_case_toggle(cx);
    }

    /// 同步翻转整词开关（测试探针：等价开关点击）。
    pub(crate) fn test_find_toggle_whole_word(&mut self, cx: &mut Context<Self>) {
        self.find_apply_whole_word_toggle(cx);
    }

    /// 替换输入框实体（测试探针：驱动输入）。
    pub(crate) fn test_find_replace_input(&self) -> Option<&gpui::Entity<ui::input::InputState>> {
        self.find_replace.as_ref()
    }

    /// 替换串快照（测试探针：输入框文本经订阅落地后断言）。
    pub(crate) fn test_find_replace_text(&self) -> String {
        self.find_replace_text.clone()
    }

    /// 测试探针：直接改写替换串（不触发事件/重扫；用于后台全部替换期间替换串变化守卫）。
    #[cfg(test)]
    pub(crate) fn test_set_find_replace_text(&mut self, text: String) {
        self.find_replace_text = text;
    }

    /// 最近一次大档「全部替换」后台化的**主线程提交墙钟**（ms；测试探针）：判别式
    /// 断言「整树 O(1) 交换」——撤 O(1) 交换改回 `apply_edit_synced`（replace_region
    /// 两次全行扫）→ 大档升至 ~4.2s → 红。未做过大档替换 = 0。
    #[cfg(test)]
    pub(crate) fn test_replace_all_commit_ms(&self) -> f64 {
        self.replace_all_commit_ms.get()
    }

    /// 最近一次大档「全部替换」撤销的**整树 Rope 回退墙钟**（ms；测试探针）：判别式
    /// 断言「O(1) 整树换回」——撤 Rope 回退改回 `replace_region` 重放 → 大档升至
    /// ~4.1s → 红。未做过大档替换撤销 = 0。
    #[cfg(test)]
    pub(crate) fn test_undo_rope_revert_ms(&self) -> f64 {
        self.undo_rope_revert_ms.get()
    }

    /// 替换按钮可用态（测试探针：只读/空查询 → 禁用断言）。
    pub(crate) fn test_find_replace_allowed(&self) -> bool {
        self.find_replace_allowed()
    }

    /// 大档「全部替换」单飞在途标志（测试探针：判别「任意一次替换结束后 inflight 必复位
    /// ——按钮不滞留『替换中…』」，含 0 匹配 / 同词短路的 payload=None 早退路径）。
    #[cfg(test)]
    pub(crate) fn test_find_replace_all_inflight(&self) -> bool {
        self.find_replace_all_inflight
    }

    /// 同步执行单处替换（测试探针：等价「替换」按钮点击）。
    pub(crate) fn test_find_replace_current(&mut self, cx: &mut Context<Self>) {
        self.find_replace_current(cx);
    }

    /// 同步执行全部替换（测试探针：等价「全部替换」按钮点击）。
    pub(crate) fn test_find_replace_all(&mut self, cx: &mut Context<Self>) {
        self.find_replace_all(cx);
    }

    // -----------------------------------------------------------------
    // 编辑区内跳转行（Ctrl+G）
    // -----------------------------------------------------------------

    /// 打开跳转行卡片（Ctrl+G 分发到活动文本 tab）：输入框自动聚焦；再次打开回显
    /// 最近一次输入并防抖重跳（recall，同 find Esc 后 F3 复用语义）。
    pub fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 首次打开懒创建输入框实体 + 订阅「文本变化 → 置脏 + 防抖；Enter/Esc（组件
        // 统一上抛 Submit/Cancel）→ 立即 flush（取消防抖）/ 关闭」。
        if self.goto_input.is_none() {
            let input = cx.new(|cx| {
                ui::input::InputState::new(window, cx)
                    .placeholder("行号（可 行:列）")
                    // 单行框：粘贴多行文本折叠为单空格（"12\n34" → "12 34"）。
                    .paste_mode(ui::input::PasteMode::StripNewlines)
            });
            let input_entity = input.clone();
            let weak_ed = cx.weak_entity();
            self._goto_sub = Some(window.subscribe(&input, cx, move |_, ev, window, cx| {
                let Some(ed) = weak_ed.upgrade() else {
                    return;
                };
                ed.update(cx, |ed, cx| match ev {
                    ui::input::InputEvent::Change => {
                        let q = input_entity.read(cx).value().to_string();
                        ed.goto_input_changed(q, cx);
                    }
                    // Enter（Submit）：取消防抖、当场 flush（与旧 goto_card_key_down 同
                    // 语义 —— 新代号作废旧任务后立即就地 flush，卡片不关、输入框持焦）。
                    ui::input::InputEvent::Submit { .. } => {
                        ed.goto.invalidate();
                        ed.goto_flush(cx);
                    }
                    ui::input::InputEvent::Cancel => ed.close_goto(window, cx),
                });
            }));
            self.goto_input = Some(input);
        }
        let was_open = self.goto.open;
        self.goto.open_bar();
        // 再次打开（上次 Esc/点外关闭）：把最近一次输入带进输入框回显（发 Change →
        // 订阅自动置脏 + 排防抖重跳）。
        if !was_open && let Some(input) = self.goto_input.clone() {
            let q = self.goto.cached.clone();
            input.update(cx, |s, scx| s.replace(q, window, scx));
        }
        // 输入框自动聚焦（已打开时重复 Ctrl+G 也聚焦回输入框）。
        if let Some(input) = self.goto_input.clone() {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
        cx.notify();
    }

    /// 关闭跳转行卡片（Esc / 点击卡片外）：保留输入缓存、焦点归还编辑器。
    pub fn close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto.close_bar();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// 输入框文本变化（订阅回调）：更新输入缓存并立即刷新内联提示（非法/目标预览
    /// 即时反馈），随后排一次防抖跳转（实际落点等防抖）。
    fn goto_input_changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.goto.cached = text;
        self.goto.invalidate();
        self.refresh_goto_hint();
        self.schedule_goto_debounce(cx);
        cx.notify();
    }

    /// 防抖调度：每变化一次起一个 [`GOTO_DEBOUNCE_MS`] 任务；到期用最新输入 flush，
    /// 仅最新代号落地（陈旧任务被作废）。
    fn schedule_goto_debounce(&mut self, cx: &mut Context<Self>) {
        let epoch = self.goto.flush_epoch;
        cx.spawn(async move |this, cx| {
            let _ = cx
                .background_executor()
                .timer(Duration::from_millis(GOTO_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |ed, cx| {
                if epoch == ed.goto.flush_epoch {
                    ed.goto_flush(cx);
                }
            });
        })
        .detach();
    }

    /// flush（防抖到期 / Enter 共用）：用最新输入解析 + clamp + 跳转（滚动可见 +
    /// 光标落位）+ 内联提示。空输入 / 非法 / 空文档 → 不跳（提示区呈现、不崩）。
    /// 卡片不关、焦点不移（Enter 后输入框保持焦点）。
    pub(super) fn goto_flush(&mut self, cx: &mut Context<Self>) {
        // 卡片已关闭（Esc/点外）→ 丢弃残留防抖：Esc 或点外关闭后老 Task 到期不得再
        // 落地「幽灵跳」（fake 执行器测不到此竞态，真实定时器会触发；K26 同类）。
        if !self.goto.open {
            return;
        }
        self.goto.dirty = false;
        // 空文档 / 大文档后台打开尚未挂载 → 跳过定位（不崩；不发误导性目标文案，
        // 跳转实际不会发生，沿旧 shell 空文档防护）。
        if self.buffer.char_count() > 0 {
            let line_count = self.buffer.line_count();
            let parsed = crate::editor::goto::parse_and_clamp(&self.goto.cached, line_count);
            if let Some(t) = parsed {
                let row0 = t.row1 - 1;
                let col0 = t.col1 - 1;
                let offset = self.offset_for_line_col(row0, col0);
                self.scroll_to_line(row0);
                // set_selection_range 已统一收口同步查找锚点（goto 属显式跳转，非 find 自身选中）。
                self.set_selection_range(offset..offset, cx);
                // 用**真实落点**（含「列超行宽」被 offset_for_line_col 静默钳制的最终列）
                // 刷新提示；「已钳制」指示沿用解析结论（行/列 < 1 / 超行数）。
                let (r, c) = self.cursor_position();
                self.goto.last = Some((r + 1, c + 1));
                let landed = crate::editor::goto::GotoTarget {
                    row1: r + 1,
                    col1: c + 1,
                    clamped: t.clamped,
                };
                let (h, e) = crate::editor::goto::hint_for(&self.goto.cached, Some(&landed));
                self.goto.hint = h;
                self.goto.hint_error = e;
                cx.notify();
                return;
            }
        }
        // 非法 / 空 / 空文档：不跳（提示区呈现，实时反馈文案为准）。
        self.refresh_goto_hint();
        cx.notify();
    }

    /// 按当前输入刷新内联提示（解析 + clamp + 文案；不跳转）。`goto_input_changed`
    /// 与 `goto_flush` 共用，保证「即时反馈」与「落点确认」同一条文案口径。
    fn refresh_goto_hint(&mut self) {
        // 空文档：任何输入都不跳 → 提示区留空（不发误导性目标/已钳制文案）。
        if self.buffer.char_count() == 0 {
            self.goto.hint.clear();
            self.goto.hint_error = false;
            return;
        }
        let line_count = self.buffer.line_count();
        let target = crate::editor::goto::parse_and_clamp(&self.goto.cached, line_count);
        let (h, e) = crate::editor::goto::hint_for(&self.goto.cached, target.as_ref());
        self.goto.hint = h;
        self.goto.hint_error = e;
    }

    // —— 测试探针 ——

    /// 跳转行状态快照 `(打开, 输入缓存, 最近目标, 内联提示文案, 是否错误)`（测试探针）。
    pub fn test_goto_state(&self) -> (bool, String, Option<(usize, usize)>, String, bool) {
        (
            self.goto.open,
            self.goto.cached.clone(),
            self.goto.last,
            self.goto.hint.clone(),
            self.goto.hint_error,
        )
    }

    /// 跳转行输入框实体（测试探针：驱动输入/断言焦点）。
    pub fn test_goto_input(&self) -> Option<&gpui::Entity<ui::input::InputState>> {
        self.goto_input.as_ref()
    }

    /// 同步走一次「防抖到期 flush」落地（测试探针：fake 执行器不轮询定时 spawn，
    /// 测试需确定性驱动跳转路径；与 `test_find_scan_now` 同姿势）。
    pub fn test_goto_flush_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        self.goto_flush(cx);
    }
}
