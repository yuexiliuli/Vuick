//! 编辑区内查找（Ctrl+F / F3）与跳转行（Ctrl+G）。find/goto 卡片的输入框接线、
//! 防抖、匹配/导航、按钮悬停提示状态（`FindBtn` / `FindTipState`）与测试探针。
//! 状态机本体在 `crate::editor::find` / `crate::editor::goto`，本层只做接线。

use std::{ops::Range, time::Duration};

use gpui::{AppContext, Context, HighlightStyle, Window};

use crate::editor::undo::EditIntent;

use super::CodeEditor;
use super::document::is_bracket_byte;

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
    /// 按钮内嵌字形（基础 unicode，非 emoji/COLR；主题色下可辨）。
    pub(crate) fn glyph(&self) -> &'static str {
        match self {
            FindBtn::Prev => "↑",
            FindBtn::Next => "↓",
            FindBtn::Close => "×",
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

    /// 开关标签文字。
    pub(crate) fn label(&self) -> &'static str {
        match self {
            FindToggle::Regex => "正则",
            FindToggle::Case => "Aa",
            FindToggle::WholeWord => "ab",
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

/// find 卡片按钮悬停提示状态（本地小浮层，无全局浮层机制）：当前悬停按钮 +
/// 是否已过延迟显示期。延迟排单走 `cx.spawn` + 后台 timer（到点仍悬停该钮才 shown），
/// 无需跨帧持久计时器（离开即清、关闭即复位）。
#[derive(Debug, Default)]
pub(crate) struct FindTipState {
    /// 当前悬停的按钮（None = 未悬停）。
    pub(crate) hover: Option<FindBtn>,
    /// 是否已显示提示（延迟 [`FIND_TIP_DELAY_MS`] 到期且仍悬停该钮）。
    pub(crate) shown: bool,
}

impl FindTipState {
    /// 当前应显示的提示按钮（hover 且已过延迟）；无则 `None`。
    pub(crate) fn shown_btn(&self) -> Option<FindBtn> {
        if self.shown { self.hover } else { None }
    }
}

/// find 卡片按钮悬停提示的浮现延迟（ms）：扫过按钮时不闪现，停留该时长仍悬停才显示。
const FIND_TIP_DELAY_MS: u64 = 400;

impl CodeEditor {
    /// 打开 find 条（Ctrl+F）：输入框自动聚焦 + 自动带上最近一次查询（若有）。
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                        ed.find_query_changed(q, cx);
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
        let was_open = self.find.open;
        self.find.open_bar();
        self.find_tip = FindTipState::default();
        // 首次打开（或上次 Esc 关闭后再次打开）：把最近一次查询带进输入框回显。
        if !was_open && let Some(input) = self.find_input.clone() {
            let q = self.find.query.clone();
            input.update(cx, |s, scx| s.replace(q, window, scx));
        }
        // 替换串同样回显（持久化，同 `find_replace_text`）。
        if !was_open && let Some(input) = self.find_replace.clone() {
            let v = self.find_replace_text.clone();
            if !v.is_empty() {
                input.update(cx, |s, scx| s.replace(v, window, scx));
            }
        }
        // 输入框自动聚焦（已打开时重复 Ctrl+F 也聚焦回输入框）。
        if let Some(input) = self.find_input.clone() {
            let fh = input.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
        }
        cx.notify();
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

    /// 输入框文本变化（订阅回调）：更新查询词并走防抖重算。
    /// 显式清空成 "" → **同步清 last_query**（防「清空→关→开」复活旧词，见 fix #3）
    /// 且不排防抖、直接落地空态（空框/空结果/不扫描）。
    fn find_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.find.query = query;
        if self.find.query.is_empty() {
            // fix #3：显式清空 = 用户不再想保留该词 → 同步清 last_query（open_bar 只
            // 在 query 为空时复活 last_query，清掉后重开即空框；F3 无词自然 no-op）。
            self.find.last_query.clear();
            self.find.invalidate();
            self.find_scan_land(cx);
        } else {
            self.find.invalidate();
            self.schedule_find_debounce(cx);
        }
        cx.notify();
    }

    /// 文本编辑失效（insert/undo/redo 编辑主链调用）：匹配表按版本重算（防抖同一条路径）。
    pub(super) fn find_edit_invalidate(&mut self, cx: &mut Context<Self>) {
        if !self.find.open && !self.find.visible {
            return; // 未在查找（也未经 F3 拉高亮）：编辑无需重算。
        }
        self.find.invalidate();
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
        let ver = self.buffer.version();
        // 空查询（用户显式清空 / 空框）→ 不扫描，直接落地空态（matches 与 query 对齐
        // → status「无匹配」、无高亮；`land` 同步清 total/桶与 last_query）。
        if self.find.query.is_empty() {
            self.find.land(ver, String::new(), Vec::new(), false, false);
            cx.notify();
            return;
        }
        // 同词重开/关条后 F3：结果已在缓存且键一致 → **零扫描恢复**（免整档重扫、
        // 不出「扫描中」，重开直接可交互）。
        if self.find.restore_cached(ver) {
            self.reveal_current_find();
            cx.notify();
            return;
        }
        // 展示结果已新鲜（同词已落地、无编辑/开关变更在途）→ 早退不重扫。
        if !self.find.matches.is_empty() && self.find.fresh_for(ver, &self.find.query) {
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
        self.find.land(ver, query, matches, capped, true);
        if let Some(t) = t_land {
            crate::prof::end("find.land", t);
        }
        let t_reveal = trace.then(std::time::Instant::now);
        self.reveal_current_find();
        if let Some(t) = t_reveal {
            crate::prof::end("find.reveal", t);
        }
        cx.notify();
        // 同步首落命中仍超上限（`capped`）→ 复用既有后台续扫把精确 total/桶补上，使
        // 「i/200+」只是过渡态。`start_find_background` 自带 `find_async_inflight` 单飞
        // 守卫（幂等：已有循环在跑则其因 epoch 已变用最新快照重跑），且**不碰 `scanning`**
        // ——已落地的「i/200+」保持可见直到后台阶段 B `land_detailed` 覆写精确数，无
        // 「扫描中…」回闪；阶段 A 早停收前 cap + 阶段 B 只计 total/桶，毫秒级后台无阻塞。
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
                    if epoch != this.find.scan_epoch {
                        return Step::Rerun;
                    }
                    if !(this.find.open || this.find.visible) {
                        this.find_async_inflight = false;
                        return Step::Finish;
                    }
                    // 首次/新查询（current 为空或旧结果已失效）聚焦首个；已有同查询新鲜结果
                    // （用户可能已导航）保持 current/光标/滚动，阶段 B 落地不得回跳。
                    let focus_first = this.find.should_focus_first(ver, &query);
                    let prev_current = this.find.current;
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
                            .land(ver, query.clone(), stage_a_front, true, focus_first);
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        let should_reveal = focus_first
                            || (prev_current.is_some() && this.find.current != prev_current);
                        if should_reveal {
                            let t_reveal = trace.then(std::time::Instant::now);
                            this.reveal_current_find();
                            if let Some(t) = t_reveal {
                                crate::prof::end("find.reveal", t);
                            }
                        }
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
                            focus_first,
                        );
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        this.find_async_inflight = false;
                        let should_reveal = focus_first
                            || (prev_current.is_some() && this.find.current != prev_current);
                        if should_reveal {
                            let t_reveal = trace.then(std::time::Instant::now);
                            this.reveal_current_find();
                            if let Some(t) = t_reveal {
                                crate::prof::end("find.reveal", t);
                            }
                        }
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
                            if epoch != this.find.scan_epoch {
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
                        if epoch != this.find.scan_epoch {
                            return Step::Rerun;
                        }
                        if !(this.find.open || this.find.visible) {
                            this.find_async_inflight = false;
                            return Step::Finish;
                        }
                        let focus_first = this.find.should_focus_first(ver, &query);
                        let prev_current = this.find.current;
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
                            focus_first,
                        );
                        if let Some(t) = t_land {
                            crate::prof::end("find.land", t);
                        }
                        this.find_async_inflight = false;
                        let should_reveal = focus_first
                            || (prev_current.is_some() && this.find.current != prev_current);
                        if should_reveal {
                            let t_reveal = trace.then(std::time::Instant::now);
                            this.reveal_current_find();
                            if let Some(t) = t_reveal {
                                crate::prof::end("find.reveal", t);
                            }
                        }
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
        let ver = self.buffer.version();
        let q = self.find.query.clone();
        let fresh = self.find.fresh_for(ver, &q);
        if self.find_async_inflight && !fresh {
            return;
        }
        if !fresh || !self.find.visible {
            self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
            self.find_scan_land(cx);
        }
    }

    /// F3 / Shift+F3 / Enter（find 条内）统一导航：当前命中 → 下一个/上一个（回绕），
    /// 滚动使当前命中可见；无匹配不动作、不回绕。
    pub(super) fn find_step(&mut self, next: bool, cx: &mut Context<Self>) {
        // 无查询词（从未查找过）→ 不动作。
        if self.find.query.is_empty() {
            return;
        }
        self.ensure_find_fresh(cx);
        if let Some((idx, off)) = self.find.step(next) {
            self.find.current = Some(idx);
            // 程序化定位（find 导航）也发光标变化事件：宿主状态栏 `Ln x, Col y` 即时
            // 跟随（对齐 goto_flush 用 `set_selection_range` 的 emit 姿势；`set_caret_to`
            // 只改选区不发事件）。
            self.set_selection_range(off..off, cx);
            self.reveal_current_find();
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
        self.find.invalidate();
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 大小写开关：翻转 + 立即重扫（同上）。默认关 = 忽略大小写（与历史一致）。
    pub(super) fn find_apply_case_toggle(&mut self, cx: &mut Context<Self>) {
        self.find.case_sensitive = !self.find.case_sensitive;
        self.find.invalidate();
        self.find_scan_land(cx);
        cx.notify();
    }

    /// 整词开关：翻转 + 立即重扫（同上）。默认关 = 子串匹配（与历史一致）；
    /// 开 = 命中需为整词（对齐 Monaco `isValidMatch` 词边界，字面量与正则同源）。
    pub(super) fn find_apply_whole_word_toggle(&mut self, cx: &mut Context<Self>) {
        self.find.whole_word = !self.find.whole_word;
        self.find.invalidate();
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

    /// 单处替换：把**当前命中区间**替换为替换串（一笔原子编辑主链 → 单撤销单元），
    /// 随后立即重扫并把「当前命中」前进到替换起点之后的首个匹配（滚动可见 + 光标落位）。
    /// 只读 / 空查询 / 0 匹配 → no-op（不 panic）。
    pub(super) fn find_replace_current(&mut self, cx: &mut Context<Self>) {
        if self.readonly || self.find.query.is_empty() {
            return;
        }
        self.ensure_find_fresh(cx);
        let Some(range) = self
            .find
            .current
            .and_then(|i| self.find.matches.get(i))
            .cloned()
        else {
            return; // 0 匹配 → no-op
        };
        let anchor = range.start;
        let repl = self.find_replace_text.clone();
        // 编辑主链（undo/高亮/折叠/预览 dirty/防抖失效一条龙）；Atomic = 单撤销单元。
        self.insert_edit(range, &repl, EditIntent::Atomic, cx);
        // 版本已变：立即重扫；重扫后把当前命中定位到「替换起点（新坐标锚点）之后」的
        // 首个匹配（替换串自身若含查询词新造命中，也自此为准）。
        self.find_scan_land(cx);
        if let Some(idx) = self.find.matches.iter().position(|m| m.start >= anchor) {
            self.find.current = Some(idx);
            let off = self.find.matches[idx].start;
            self.set_selection_range(off..off, cx);
            self.reveal_current_find();
        } else {
            // 替换点之后无匹配：显式收拢当前命中——`find_scan_land` 的 focus_first 已把
            // current 置为首个残留匹配，此处必须清掉，否则替换最后一处后高亮会停在首个
            // 残留上，与「无下一匹配」语义矛盾（判别式测试 `find_replace_last_current_resets_to_none`）。
            self.find.current = None;
        }
        // 消费掉 `insert_edit` 排的防抖（200ms 后带 focus_first 重扫会把 current 拉回首）
        // ：推进扫描代号，让残留防抖任务到期判定 epoch 失配而丢弃。
        self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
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
    /// 主线程单笔 O(1) 整树交换提交；小档（≤ 门槛）保持**同步**路径逐字节不变（零回归）。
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
        // 编辑主链（单撤销单元）；完成后重扫（版本已变自失效）。
        self.insert_edit(first..last, &new_span, EditIntent::Atomic, cx);
        self.find_scan_land(cx);
        // 丢弃残留防抖（同单处替换，防把 current 拉回首）。
        self.find.scan_epoch = self.find.scan_epoch.wrapping_add(1);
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
    /// - **应用**：主线程拼接首→末匹配区间 + 单笔 `insert_edit(Atomic)` +
    ///   `find_scan_land` + 推进 `scan_epoch` 丢残留防抖（镜像同步路径尾部）；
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
                this.find_scan_land(cx);
                // 丢弃残留防抖（同同步路径，防把 current 拉回首）。
                this.find.scan_epoch = this.find.scan_epoch.wrapping_add(1);
                cx.notify();
            });
        })
        .detach();
    }

    /// find 卡片按钮悬停：进入登记悬停钮 + 排一单「延迟显示提示」（到点仍悬停该钮
    /// 才 `shown`；换钮/移出后旧单到点自检丢弃）；移出立即清 hover + 隐藏提示。
    pub(super) fn find_btn_hover(&mut self, cx: &mut Context<Self>, btn: FindBtn, hovered: bool) {
        if hovered {
            if self.find_tip.hover != Some(btn) {
                self.find_tip.hover = Some(btn);
                self.find_tip.shown = false;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(FIND_TIP_DELAY_MS))
                        .await;
                    let _ = this.update(cx, |ed, cx| {
                        if ed.find_tip.hover == Some(btn) {
                            ed.find_tip.shown = true;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        } else if self.find_tip.hover == Some(btn) {
            self.find_tip.hover = None;
            self.find_tip.shown = false;
        }
        cx.notify();
    }

    /// 当前命中所处行滚进可视区（纵向；当前命中必在当前环境可见）。
    fn reveal_current_find(&mut self) {
        if let Some(r) = self.find.current.and_then(|i| self.find.matches.get(i)) {
            let row = self.buffer.line_of_offset(r.start);
            self.reveal_row(row);
        }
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
    pub(crate) fn test_find_tip_state(&self) -> Option<(FindBtn, bool)> {
        self.find_tip.hover.map(|b| (b, self.find_tip.shown))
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
