// ---------------------------------------------------------------------------
// 编辑区内查找（Ctrl+F / F3）——行为表 + 错误映射的 `#[gpui::test]` 交互断言
// ---------------------------------------------------------------------------

use gpui::{Hsla, ParentElement as _, Styled as _};
use std::ops::Range;

/// 取编辑器实体句柄（`host.read` 须经 `cx.update` 内部，见既有 helper 姿势）。
fn ed_of(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<CodeEditor> {
    cx.update(|_, cx| host.read(cx).ed.clone())
}

/// 打开 find 条（模拟 Ctrl+F 分发后的落点）+ 返回输入框实体句柄。
fn open_find(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<ui::input::InputState> {
    let ed = ed_of(host, cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find(window, ecx));
    });
    settle(cx);
    cx.update(|_, cx| ed.read(cx).test_find_input().cloned().unwrap())
}

/// 触发 Ctrl+H 行为核心（模拟 S2 键位分发后的落点）并返回 `(find 输入, replace 输入)`。
fn open_find_replace(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
) -> (Entity<ui::input::InputState>, Entity<ui::input::InputState>) {
    let ed = ed_of(host, cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find_replace(window, ecx));
    });
    settle(cx);
    cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_input().cloned().unwrap(),
            e.test_find_replace_input().cloned().unwrap(),
        )
    })
}

/// 以 Ctrl+H 语义打开查找并强制展开替换行（返回 find 输入框；替换行控件可点）。
/// 依赖替换行可见/点击的测试统一用它；语义断言与旧 `open_find` 完全一致（聚焦 find、
/// 不 seed 空选区、不重锚）。
fn open_replace(host: &Entity<Host>, cx: &mut VisualTestContext) -> Entity<ui::input::InputState> {
    let (find, _) = open_find_replace(host, cx);
    find
}

// ---------------------------------------------------------------------------
// find tip 锚定按钮测试专用宿主：编辑器下移 120px（模拟 shell 标题栏/标签栏），
// 给卡片上方留出窗口内空间以验证「tip 底边 = 按钮上缘 − FIND_TIP_GAP_PX」原始锚点
// （默认 Host 编辑器贴窗口顶 y=0，tip 原始位置会越出窗口上沿并被 6px snap 夹回）。
// ---------------------------------------------------------------------------
struct OffsetHost {
    ed: Entity<CodeEditor>,
}
impl Render for OffsetHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().relative().child(
            gpui::div()
                .absolute()
                .top(px(120.))
                .left(px(0.))
                .right(px(0.))
                .bottom(px(0.))
                .child(self.ed.clone()),
        )
    }
}

fn open_top_offset<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<OffsetHost>, &'a mut VisualTestContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        ed.update(cx, |ed, _| ed.set_text(text));
        OffsetHost { ed }
    });
    let cx: &mut VisualTestContext = cx;
    settle(cx);
    (host, cx)
}

fn ed_of_offset(host: &Entity<OffsetHost>, cx: &mut VisualTestContext) -> Entity<CodeEditor> {
    cx.update(|_, cx| host.read(cx).ed.clone())
}

fn focus_offset(host: &Entity<OffsetHost>, cx: &mut VisualTestContext) {
    let ed = ed_of_offset(host, cx);
    cx.update(|window, cx| {
        let fh = ed.read(cx).focus_handle();
        window.focus(&fh, cx);
    });
    settle(cx);
}

fn open_find_offset(
    host: &Entity<OffsetHost>,
    cx: &mut VisualTestContext,
) -> Entity<ui::input::InputState> {
    let ed = ed_of_offset(host, cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find(window, ecx));
    });
    settle(cx);
    cx.update(|_, cx| ed.read(cx).test_find_input().cloned().unwrap())
}

fn open_replace_offset(
    host: &Entity<OffsetHost>,
    cx: &mut VisualTestContext,
) -> Entity<ui::input::InputState> {
    let ed = ed_of_offset(host, cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.open_find_replace(window, ecx));
    });
    settle(cx);
    cx.update(|_, cx| ed.read(cx).test_find_input().cloned().unwrap())
}

fn type_query_offset(
    host: &Entity<OffsetHost>,
    cx: &mut VisualTestContext,
    q: &str,
    input: &Entity<ui::input::InputState>,
) {
    let ed = ed_of_offset(host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value(q, window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    settle(cx);
}

/// 悬停元素 id 中心并推进时钟 ≥400ms 使 tip 显示，返回 (按钮盒, tip 盒)。
fn hover_and_wait_tip(cx: &mut VisualTestContext, id: &'static str) -> (Bounds, Bounds) {
    let b = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} 应渲染"));
    let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    settle(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    let tip = cx.debug_bounds("find-tip").expect("find-tip 浮层应渲染");
    (b, tip)
}

/// 断言 tip 锚在按钮盒正上方：底边 = 按钮上缘 − FIND_TIP_GAP_PX，水平中心 ≈ 按钮中心
/// （`viewport_w = Some(w)` 时允许窗口右缘 6px snap 造成的横向偏移，并断言 tip 仍在
/// 窗口 6px 边距内；纵向仍须原始锚点）。
fn assert_tip_above_btn(tip: &Bounds, btn: &Bounds, label: &str, viewport_w: Option<f32>) {
    let gap = bounds_top(btn) - bounds_bottom(tip);
    assert!(
        (gap - crate::view::FIND_TIP_GAP_PX).abs() <= 1.5,
        "{label}: tip 底边应在按钮上缘上方 {}px：gap={gap:.1} tip={tip:?} btn={btn:?}",
        crate::view::FIND_TIP_GAP_PX
    );
    assert!(
        bounds_top(tip) < bounds_top(btn),
        "{label}: tip 应位于按钮上方：tip={tip:?} btn={btn:?}"
    );
    let tip_mid = tip.origin.x.as_f32() + tip.size.width.as_f32() * 0.5;
    let btn_mid = btn.origin.x.as_f32() + btn.size.width.as_f32() * 0.5;
    let dx = (tip_mid - btn_mid).abs();
    match viewport_w {
        None => assert!(
            dx <= 1.5,
            "{label}: tip 中心 x 应横贴按钮中心：dx={dx:.1} tip={tip:?} btn={btn:?}"
        ),
        Some(w) => {
            assert!(
                bounds_left(tip) >= 6.0 - 1.5 && bounds_right(tip) <= w - 6.0 + 1.5,
                "{label}: tip 应留在窗口 6px 边距内：tip={tip:?} viewport_w={w:.1}"
            );
            assert!(
                dx <= 1.5 || bounds_right(tip) >= w - 6.0 - 2.0,
                "{label}: 中心偏移只能由右缘 6px window snap 解释：dx={dx:.1} tip={tip:?} w={w:.1}"
            );
        }
    }
}

/// 某个 find/replace 输入框是否持当前窗口焦点。
fn input_has_focus(input: &Entity<ui::input::InputState>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        let fh = input.read(cx).focus_handle(cx);
        window.focused(cx) == Some(fh)
    })
}

/// 驱动输入框文本变化（等同用户打字 → 订阅置脏 + 防抖），并同步走一次重扫落地。
/// 注意：gpui 事件订阅回调在**效果刷新区间**（`run_until_parked`）投递，非 emit 同步——
/// 故 set_value 后须先 settle 让钩子把查询词写进状态，再手动触发重扫。
fn type_query(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    q: &str,
    input: &Entity<ui::input::InputState>,
) {
    let ed = ed_of(host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value(q, window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    settle(cx);
}

/// 单行框粘贴折叠（P3 第二部分）：粘贴多行文本 → 折叠为单空格（无换行进查询词）。
#[gpui::test]
fn find_input_paste_strips_newlines(cx: &mut TestAppContext) {
    use gpui::{ClipboardItem, EntityInputHandler};
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    // 模拟 OS 粘贴（EntityInputHandler::paste → PasteMode::StripNewlines 折叠路径）。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| {
            s.paste(ClipboardItem::new_string("aa\nbb".to_string()), window, scx)
        });
    });
    settle(cx);

    let value = cx.update(|_, cx| input.read(cx).value().to_string());
    assert_eq!(value, "aa bb", "粘贴多行应折叠为单空格，实际 {:?}", value);
    assert!(!value.contains('\n'), "查询词不得含换行");
    // 折叠结果经 Change 订阅进查询状态。
    let q = cx.update(|_, cx| ed.read(cx).test_find_state().4);
    assert_eq!(q, "aa bb", "find 查询词应为折叠后文本");
}

/// 打开即聚焦输入框、不带查询；已输入过则再次打开回显最近查询。
#[gpui::test]
fn find_open_focuses_input_and_recalls_query(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa cc aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);

    let (open, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(open, "Ctrl+F 应打开 find 条");
    assert_eq!(n, 0, "首次打开不自动计算匹配");
    assert!(q.is_empty(), "无最近查询 → 空查询词");
    let input_focused = cx.update(|window, cx| {
        let i = input.read(cx).focus_handle(cx);
        window.focused(cx) == Some(i)
    });
    assert!(input_focused, "打开后输入框应自动聚焦");

    // 输入 + 关闭（Esc）→ 保留上次查询；再次 Ctrl+F 回显。
    type_query(&host, cx, "aa", &input);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let (open, _, n, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(!open && n == 0, "Esc 应关条并移除全部高亮");
    let input2 = open_find(&host, cx);
    let q2 = cx.update(|_, cx| ed.read(cx).test_find_state().4);
    assert_eq!(q2, "aa", "再次打开应回显最近查询");
    let shown = cx.update(|_, cx| input2.read(cx).value().to_string());
    assert_eq!(shown, "aa", "输入框文本应回显最近查询");
}

/// 输入词 → 防抖后：高亮全部匹配 + 首个为当前命中 + 状态「i/N」；
/// 静默选中整匹配，目标已在视口内 → 不滚动。
#[gpui::test]
fn find_input_highlights_all_and_first_as_current(cx: &mut TestAppContext) {
    let text = "hello world hello\nHELLO hi hello\n别处";
    let (host, cx) = open(cx, text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    let scroll_before = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());

    type_query(&host, cx, "hello", &input);

    let (_, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis, "输入后应绘制高亮");
    assert_eq!(
        n, 4,
        "大小写不敏感命中 4 处：行 0×2 + 行 1（HELLO/hello）×2"
    );
    assert_eq!(cur, Some(0), "首个匹配为当前命中");
    assert_eq!(q, "hello");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "1/4");
    let (sel_range, scroll_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.selection().range(), e.test_text_scroll_top())
    });
    assert_eq!(sel_range, 0..5, "输入落地静默选中完整匹配（0..5）");
    assert_eq!(scroll_after, scroll_before, "目标已在视口内 → 视口不滚");

    // 渲染层：行 0 消费段含两段查找底色、当前（0..5）与非当前（12..17）底色不同。
    let row0 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 0, 0))
    });
    let row0 = &row0[0].1;
    let colors = cx.update(|_, cx| ui::theme::Theme::global(cx).colors);
    let want_cur: Hsla = colors.editor_find_current_bg.into();
    let want_other: Hsla = colors.editor_find_match_bg.into();
    let segs: Vec<(Range<usize>, Hsla)> = row0
        .iter()
        .filter_map(|(r, s)| s.background_color.map(|bg| (r.clone(), bg)))
        .collect();
    assert_eq!(segs.len(), 2, "行 0 应有 2 段查找底色：{segs:?}");
    assert_eq!(segs[0].0, 0..5, "首个匹配（当前）");
    assert_eq!(segs[0].1, want_cur, "当前命中用强调色");
    assert_eq!(segs[1].0, 12..17, "第二个匹配（非当前）");
    assert_eq!(segs[1].1, want_other, "其余匹配用普通底色");
}

/// Enter=下一个、Shift+Enter（`find_prev`）上一个：以当前 selection 为锚、选中完整匹配；
/// 视口内不滚，回绕/远端目标才滚动；跨循环回绕。
#[gpui::test]
fn find_next_prev_wrap_and_reveal(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80).map(|i| format!("needle-{i}")).collect();
    let (host, cx) = open(cx, &lines.join("\n"));
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);

    let ls1 = cx.update(|_, cx| ed.read(cx).offset_for_line_col(1, 0));
    let ls79 = cx.update(|_, cx| ed.read(cx).offset_for_line_col(79, 0));

    // 当前 = 首个（行 0），整匹配已被选中。
    let (rng, sel, scroll0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(rng, Some(0..6), "「needle」在行 0 起点");
    assert_eq!(sel, 0..6, "输入落地选中完整匹配");

    // Enter：selection.end(6) 为锚 → 下一个匹配（行 1）；整匹配选中，head 在匹配尾。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (cur, sel, pos, scroll1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.cursor_position(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(cur, Some(ls1..ls1 + 6), "第二个匹配在行 1");
    assert_eq!(sel, ls1..ls1 + 6, "Enter 选中完整匹配（行 1）");
    assert_eq!(pos, (1, 6), "光标 head 在匹配尾（行 1 列 6）");
    assert_eq!(scroll1, scroll0, "目标已在视口内 → 不滚动");

    // Shift+Enter（find_prev）：selection.start 为锚 → 上一个回到行 0；视口内不滚。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur, sel, scroll2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(cur, Some(0..6), "上一个回到行 0");
    assert_eq!(sel, 0..6, "Prev 选中完整匹配（行 0）");
    assert_eq!(scroll2, scroll0, "目标已在视口内 → Prev 不滚动");

    // 回绕：从行 0 上一个 → 末尾（行 79）；目标在视口外 → 滚动并整匹配选中。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur, sel, top) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(cur, Some(ls79..ls79 + 6), "开头回绕到末尾（行 79）");
    assert_eq!(sel, ls79..ls79 + 6, "回绕目标选中整匹配");
    assert!(
        top > 0 && top <= 79 && 79 < top + 60,
        "视口外目标回绕后应滚进可视区：viewport_top={top}"
    );
    let _ = input;
}

/// find 条内按 Enter 不插入换行（编辑器 on_action(&Enter) 被 find 条吞掉）。
#[gpui::test]
fn find_bar_enter_does_not_insert_newline(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let _ = open_find(&host, cx);
    let input = cx.update(|_, cx| ed.read(cx).test_find_input().cloned().unwrap());
    type_query(&host, cx, "aa", &input);
    let before = editor_text(&host, cx);
    // 输入框持焦：按 Enter（key_down 走 find 条导航；Enter action 被吞 → 不换行）。
    cx.simulate_keystrokes("enter");
    for _ in 0..4 {
        cx.run_until_parked();
    }
    let after = editor_text(&host, cx);
    assert_eq!(after, before, "find 条内 Enter 不得向编辑器插入换行");
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(3..5), "Enter 应导航到下一个匹配");
}

/// Esc 关闭：移除全部高亮、保留 last query 供 F3 复用、焦点归还编辑器。
#[gpui::test]
fn find_esc_clears_highlights_and_restores_focus(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    let (_, vis, n, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis && n == 2, "输入后有高亮");

    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let (open, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(!open && !vis && n == 0 && cur.is_none(), "Esc 清高亮");
    assert_eq!(q, "aa", "last query 保留");
    let focused = cx.update(|window, cx| {
        let fh = ed.read(cx).focus_handle();
        window.focused(cx) == Some(fh)
    });
    assert!(focused, "Esc 后焦点归还编辑器");
    let _ = input;
}

/// F3/Shift+F3：复用上次查询（关条后亦可）——重新拉起高亮并从首个走下一个/上一个。
#[gpui::test]
fn find_f3_reuses_last_query_when_closed(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo foo foo");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    // 关条（Esc）：高亮清除、last_query="foo"。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);

    // F3（关条）：复用上次查询 → 重新高亮 + 按当前 selection 锚（首匹配尾 3）走下一个（匹配 1）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (vis, n, cur, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().1,
            e.test_find_state().2,
            e.test_find_current_range(),
            e.selection().range(),
        )
    });
    assert!(vis && n == 3, "F3 应重新拉起高亮");
    assert_eq!(cur, Some(4..7), "F3 复用「foo」按 selection 锚走到下一个");
    assert_eq!(sel, 4..7, "F3 选中完整匹配");

    // Shift+F3：上一个 → 0（按 selection.start=4 回退）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.selection().range())
    });
    assert_eq!(cur, Some(0..3), "Shift+F3 回到首个");
    assert_eq!(sel, 0..3, "Shift+F3 选中完整匹配");
    let _ = input;
}

/// F3：从未查找过（无上次查询）→ 不动作。
#[gpui::test]
fn find_f3_no_last_query_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "nothing here");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let before = cx.update(|_, cx| ed.read(cx).selection().head());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let after = cx.update(|_, cx| ed.read(cx).selection().head());
    assert_eq!(before, after, "无上次查询 → F3/Shift+F3 不动作");
}

/// 空文档：find 条正常打开、状态「无匹配」，不崩。
#[gpui::test]
fn find_empty_doc_ok(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "x", &input);
    let (open, vis, n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().0,
            e.test_find_state().1,
            e.test_find_state().2,
            e.test_find_state().3,
        )
    });
    assert!(open, "空文档 find 条正常打开");
    // 重扫落地后「高亮层已武装见」但无匹配可画（is_active=false），状态「无匹配」。
    assert_eq!((vis, n, cur), (true, 0, None), "空文档无匹配");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");
}

/// 有内容但无匹配：状态「无匹配」，Enter/Shift+Enter 不动作、不回绕。
#[gpui::test]
fn find_no_match_enter_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc def ghi");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "zzz", &input);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");
    let head0 = cx.update(|_, cx| ed.read(cx).selection().head());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let head1 = cx.update(|_, cx| ed.read(cx).selection().head());
    assert_eq!(head0, head1, "无匹配时 Enter/Shift+Enter 不动作");
    let _ = input;
}

/// 匹配上限截断：>FIND_MATCH_CAP 匹配 → 同步首落截断「i/N+」过渡态，随后后台**全量收集**
/// 升级为「i/精确N」+ **全量导航**（matches.len()=N，F3/Enter 可越过 200 遍历到第 N 处）。
#[gpui::test]
fn find_cap_truncates_and_status(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, &"x ".repeat(6000));
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "x", &input);
    // type_query 内 settle 已泵满后台续扫：全量收集 + 精确 total 升级（「6000+」→「6000」）。
    let n = cx.update(|_, cx| ed.read(cx).test_find_state().2);
    assert_eq!(n, 6000, "后台全量收集后 matches.len()=精确 N（6000 处，非 200 截断）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(0..1),
        "首个匹配为当前"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(6000),
        "后台续扫应升级精确 total=6000（'x' 全档出现 6000 次）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/6000",
        "后台续扫后 status 显示精确 total（200+ 被取代）"
    );
    // 全量导航放开全部 N：连续 F3 越过 cap 200 到第 301 处（idx 300，'x'@600..601：
    // "x "×300 = 600B，第 301 个 'x' 起点 600）——判别式：撤全量收集 → 在 200 内回绕、
    // 落点非 600..601 → 红。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(300), "导航越过 200 到第 301 处（idx 300）");
    assert_eq!(cur, Some(600..601), "第 301 个命中落点 'x'@600（越 200 不截断）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "301/6000",
        "越 200 后 status 仍精确 i/N（i=301）"
    );
    // 回退 300 步回 idx 0（反向导航同样越过 200 正常）→ 再向前一步回绕到 N-1（第
    // 6000 处）：idx 5999、落点 'x'@11998..11999、status「6000/6000」。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    }
    let idx = cx.update(|_, cx| ed.read(cx).test_find_state().3);
    assert_eq!(idx, Some(0), "反向导航 300 步回 idx 0");
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(5999), "回绕到 N-1（第 6000 处）");
    assert_eq!(cur, Some(11998..11999), "末命中落点 'x'@11998");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "6000/6000",
        "回绕后 status 末位 i=N"
    );
}

/// 文本变更失效重算：编辑后匹配表按 (buffer 版本, 查询词) 失效，导航重扫出新结果。
#[gpui::test]
fn find_invalidates_after_edit(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo foo");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        2,
        "初始 2 个匹配"
    );

    // 输入落地现在选中整匹配（0..3）；编辑前先把光标塌缩到 0，避免编辑替换选区。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    // 在偏前位置插入一个 foo → 3 个匹配。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.insert_text(" foo", ecx));
    });
    settle(cx);
    // 编辑置脏后 F3/Enter 导航触发重扫（Inspect 不选匹配），再从当前 selection 走下一个（4..7）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_current_range())
    });
    assert_eq!(n, 3, "编辑后重算应含新匹配（缓存按版本失效）");
    assert_eq!(cur, Some(4..7), "从重定位的首个走到下一个（第二个 foo）");
    let _ = input;
}

/// 中文/emoji 前的查找：字节偏移不串位（UTF-16/IME 安全，行内命中恰在字符边界）。
#[gpui::test]
fn find_cjk_emoji_byte_offsets_no_shift(cx: &mut TestAppContext) {
    let text = "中文查找查找🎉\n下一行查找";
    let (host, cx) = open(cx, text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "查找", &input);
    let m = cx.update(|_, cx| ed.read(cx).test_find_matches());
    assert_eq!(
        m,
        vec![6..12, 12..18, 32..38],
        "中文/emoji 前匹配字节区间不串位"
    );
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(6..12), "首个命中=行 0 第一处");
}

/// 打开 find 条并渲染多帧 + 滚动：不破坏 scrollbar 命中/滚动/覆盖定位（不崩 + 可滚）。
#[gpui::test]
fn find_bar_does_not_break_scrolling(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..200).map(|i| format!("row-{i}")).collect();
    let (host, cx) = open(cx, &lines.join("\n"));
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "row", &input);
    // 多帧渲染（find 条常开）+ 滚动到底：编辑器照常可滚、窗口基址推进。
    for _ in 0..4 {
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_bottom()));
    settle(cx);
    let top_row = cx.update(|_, cx| ed.read(cx).viewport_top_line());
    assert!(
        top_row > 150,
        "find 条打开时竖向滚动仍生效：viewport_top={top_row}"
    );
    let _ = input;
}

/// 中大档（90k 行，低于 100k 检索异步阈值 → 同步首落）匹配收集：同步首落截断 → 后台
/// 续扫**全量收集 + 精确 total**（「i/200+」只是过渡态，同步首落后由既有后台续扫补精确
/// 数 + 全量导航）、不崩。默认 `#[ignore]`（真机墙钟探针——收集墙钟在 debug 下随机器抖动，
/// K3 只比相对值）；常规套件用中小夹具覆盖同一逻辑（`find_cap_truncates_and_status` +
/// `find_mid_doc_sync_capped_background_upgrades_precise`）。
#[gpui::test]
#[ignore = "中大档真机墙钟探针，手动运行：只验证不崩 + 同步首落截断→后台续扫全量+精确"]
fn find_large_doc_ignored_cap(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..90_000)
        .map(|i| format!("log line {i} needle-{i}"))
        .collect();
    let text = lines.join("\n");
    drop(lines);
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    // 90k 行 < 100k 异步阈值 → 同步首落「i/200+」；type_query 内 settle 已泵满后台续扫 →
    // 精确 total + 全量收集（每行一处 needle，全量 matches.len()=90000，非 200 截断）。
    let n = cx.update(|_, cx| ed.read(cx).test_find_state().2);
    assert_eq!(
        n,
        90_000,
        "中大档全量收集：matches.len()=精确 N=90000（非 200 截断）"
    );
    // 90k 行 < 100k 异步阈值 → 同步首落「i/200+」；type_query 内 settle 已泵满后台续扫 → 精确 total。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(90_000),
        "后台续扫应升级精确 total=90000（每行一处 needle）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/90000",
        "后台续扫后 status 显示精确 total（200+ 被取代）"
    );
    // 全量导航越过 200：连续 F3 到 idx 300（第 301 处命中）→ 落点命中文本 = needle。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(300), "全量导航越过 200 到第 301 处（idx 300）");
    let cur = cur.expect("越 200 后仍应定位到当前命中");
    assert_eq!(
        &text[cur],
        "needle",
        "落点命中文本 = needle（真命中，非截断回绕）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "301/90000",
        "越 200 后 status 仍精确 i/N"
    );
    let _ = input;
}

/// 点击指定元素 id 中心（模拟 move+down+up → on_click）；滚动/几何断言与 `debug_bounds`
/// 同坐标空间。
fn click_element(cx: &mut VisualTestContext, id: &'static str) {
    let b = cx.debug_bounds(id).expect("目标元素应渲染");
    let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    settle(cx);
}

// ---------------------------------------------------------------------------
// find 卡片几何 / 响应式断言 helper
// ---------------------------------------------------------------------------

type Bounds = gpui::Bounds<gpui::Pixels>;

fn bounds_left(b: &Bounds) -> f32 {
    b.origin.x.as_f32()
}
fn bounds_top(b: &Bounds) -> f32 {
    b.origin.y.as_f32()
}
fn bounds_right(b: &Bounds) -> f32 {
    (b.origin.x + b.size.width).as_f32()
}
fn bounds_bottom(b: &Bounds) -> f32 {
    (b.origin.y + b.size.height).as_f32()
}

/// `inner` 必须（含容差 1px）落在 `outer` 内。
fn assert_inside(inner: &Bounds, outer: &Bounds, what: &str) {
    assert!(
        bounds_left(inner) >= bounds_left(outer) - 1.0
            && bounds_top(inner) >= bounds_top(outer) - 1.0
            && bounds_right(inner) <= bounds_right(outer) + 1.0
            && bounds_bottom(inner) <= bounds_bottom(outer) + 1.0,
        "{what} 应落在容器内：inner={inner:?} outer={outer:?}"
    );
}

/// 两矩形不得重叠（容差 0.5px）。
fn assert_no_overlap(a: &Bounds, b: &Bounds, what: &str) {
    let sep = bounds_right(a) <= bounds_left(b) + 0.5
        || bounds_right(b) <= bounds_left(a) + 0.5
        || bounds_bottom(a) <= bounds_top(b) + 0.5
        || bounds_bottom(b) <= bounds_top(a) + 0.5;
    assert!(sep, "{what} 不得重叠：a={a:?} b={b:?}");
}

/// 输入 host（Input 元素代理 bounds）必须完整落在 wrapper 内且高度=24（Regular Input 不被裁）。
fn assert_input_host_fits(host_bounds: &Bounds, wrap: &Bounds, what: &str) {
    assert_inside(host_bounds, wrap, what);
    assert!(
        (host_bounds.size.height.as_f32() - 24.0).abs() <= 0.5,
        "{what} 的 Input host 高应为 24（Regular Input 原高）：{host_bounds:?}"
    );
    assert!(
        host_bounds.size.width.as_f32() > 0.0,
        "{what} 的 Input host 宽应 >0：{host_bounds:?}"
    );
}

/// 卡片为编辑区右上角内缘的 VSCode 风格浮层（折叠态）：目标宽 419、贴顶 8、右缘让出
/// 滚动条+8、折叠高 33；左折叠箭头 18 / 右关闭 22×22 绝对定位、计数 69 居中、nav 22×22；
/// 折叠态替换行/按钮无 bounds；控件互不重叠且全部在卡内。
#[gpui::test]
fn find_card_compact_at_top_right(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);

    let card = cx.debug_bounds("find-bar").expect("find 卡片应渲染");
    let ed = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let layout = crate::view::find_card_layout(ed.size.width.as_f32());
    assert!(
        (layout.card_w - 419.0).abs() < 0.01,
        "宽窗下卡片目标宽应 =419：layout={layout:?} ed_w={}",
        ed.size.width.as_f32()
    );
    assert!(
        (card.size.width.as_f32() - layout.card_w).abs() < 1.5,
        "卡片实际宽应 ≈ 布局目标宽（{:.0} vs {:.0}）：{card:?}",
        card.size.width.as_f32(),
        layout.card_w
    );
    // 顶部小边距 8；右缘让出滚动条宽 + 8。
    assert!(
        (bounds_top(&card) - bounds_top(&ed) - 8.0).abs() < 1.5,
        "卡片应贴编辑区顶部内缘（8px）：card={card:?} ed={ed:?}"
    );
    let expect_right =
        bounds_right(&ed) - ui::scrollbar::scrollbar_width().as_f32() - 8.0;
    assert!(
        (bounds_right(&card) - expect_right).abs() < 1.5,
        "卡片右缘应让出滚动条（card_right={:.1} expect={expect_right:.1}）",
        bounds_right(&card)
    );
    // 折叠高 ≈ 33（3 + 26 + 4，border-box；容差 1.5）。
    assert!(
        (card.size.height.as_f32() - layout.collapsed_h).abs() < 1.5,
        "折叠态卡高应 ≈{}（实际 {:.1}）：{card:?}",
        layout.collapsed_h,
        card.size.height.as_f32()
    );

    // 折叠箭头：18 宽、贴卡片左缘、高=卡高；close：top5/right4 的 22×22。
    let toggle = cx
        .debug_bounds("find-toggle-replace-btn")
        .expect("折叠箭头应渲染");
    assert!(
        (toggle.size.width.as_f32() - 18.0).abs() < 0.6,
        "折叠箭头槽宽应 18：{toggle:?}"
    );
    assert!(
        (bounds_left(&toggle) - bounds_left(&card) - 1.0).abs() < 0.8,
        "折叠箭头应贴卡片左缘（border 内缩 1）：toggle={toggle:?} card={card:?}"
    );
    let close = cx.debug_bounds("find-close-btn").expect("关闭按钮应渲染");
    let prev = cx.debug_bounds("find-prev-btn").expect("上一项按钮应渲染");
    let next = cx.debug_bounds("find-next-btn").expect("下一项按钮应渲染");
    for (id, b) in [("prev", &prev), ("next", &next), ("close", &close)] {
        assert!(
            (b.size.width.as_f32() - 22.0).abs() < 0.6
                && (b.size.height.as_f32() - 22.0).abs() < 0.6,
            "{id} 应 22×22：{b:?}"
        );
    }
    assert!(
        (bounds_top(&close) - bounds_top(&card) - 6.0).abs() < 0.8,
        "close 应 top5（border 内缩 1 → 卡顶+6）：{close:?} card={card:?}"
    );
    assert!(
        (bounds_right(&card) - bounds_right(&close) - 5.0).abs() < 0.8,
        "close 应 right4（border 内缩 1 → 卡右-5）：{close:?} card={card:?}"
    );

    // 计数固定 69 居中；输入 wrapper 宽 = layout.input_w（两行同宽同 x 见展开态测试）。
    let count = cx.debug_bounds("find-count").expect("find-count 应渲染");
    assert!(
        (count.size.width.as_f32() - 69.0).abs() < 0.6,
        "计数区固定宽应 69：{count:?}"
    );
    let wrap = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("find 输入 wrapper 应渲染");
    let host_bounds = cx
        .debug_bounds("find-bar-input-host")
        .expect("find 输入 host 应渲染");
    assert!(
        (wrap.size.width.as_f32() - layout.input_w).abs() < 1.5,
        "输入 wrapper 宽应 = layout.input_w（{:.1} vs {:.1}）：{wrap:?}",
        wrap.size.width.as_f32(),
        layout.input_w
    );
    assert_input_host_fits(&host_bounds, &wrap, "folded find input");
    // 行左缘 = 卡左 + border1 + pl9 + ml17 = 27（容差 0.8）。
    assert!(
        (bounds_left(&wrap) - bounds_left(&card) - 27.0).abs() < 0.8,
        "输入 wrapper 左缘应 = 卡左+27：wrap={wrap:?} card={card:?}"
    );

    // chips：Aa→ab→.* 顺序、各 20×20、都在 wrapper 内且位于 Input host 右侧。
    let case = cx.debug_bounds("find-case-toggle").expect("Aa chip 应渲染");
    let whole = cx
        .debug_bounds("find-whole-word-toggle")
        .expect("ab chip 应渲染");
    let regex = cx.debug_bounds("find-regex-toggle").expect(".* chip 应渲染");
    for (id, b) in [("Aa", &case), ("ab", &whole), (".*", &regex)] {
        assert!(
            (b.size.width.as_f32() - 20.0).abs() < 0.6
                && (b.size.height.as_f32() - 20.0).abs() < 0.6,
            "{id} chip 应 20×20：{b:?}"
        );
        assert_inside(b, &wrap, &format!("{id} chip"));
    }
    assert!(
        bounds_right(&host_bounds) <= bounds_left(&case) + 0.5
            && bounds_left(&case) < bounds_left(&whole)
            && bounds_left(&whole) < bounds_left(&regex),
        "chip 顺序应为 Input host → Aa → ab → .*：host={host_bounds:?} case={case:?} whole={whole:?} regex={regex:?}"
    );

    // 关键控件互不重叠 + 全部在卡内。
    for (id, b) in [
        ("toggle", &toggle),
        ("wrap", &wrap),
        ("count", &count),
        ("prev", &prev),
        ("next", &next),
        ("close", &close),
    ] {
        assert_inside(b, &card, id);
    }
    assert_no_overlap(&toggle, &wrap, "折叠箭头 vs 输入框");
    assert_no_overlap(&wrap, &count, "输入框 vs 计数");
    assert_no_overlap(&count, &prev, "计数 vs 上一项");
    assert_no_overlap(&prev, &next, "上一项 vs 下一项");
    assert_no_overlap(&next, &close, "下一项 vs 关闭");

    // 折叠态：替换行/输入/按钮全部无 bounds（条件渲染）。
    for id in [
        "find-replace-row",
        "find-replace-input-wrap",
        "find-replace-btn",
        "find-replace-all-btn",
    ] {
        assert!(
            cx.debug_bounds(id).is_none(),
            "折叠态 {id} 不应渲染（无 bounds）"
        );
    }
    let _ = input;
}

/// 纯函数布局门槛：宽窗 419 全显示；窄窗按阈值隐藏 count（<334）、替换动作（<310）、
/// prev/next（<257），且任何宽度下两行输入同宽、非负、不越行宽。
#[test]
fn find_card_layout_responsive_thresholds() {
    let wide = crate::view::find_card_layout(1920.);
    assert!((wide.card_w - 419.0).abs() < 0.01, "宽窗卡宽 419：{wide:?}");
    assert!(wide.show_count && wide.show_nav && wide.show_replace_actions);
    // 行宽 = 419 - 2(border) - 9 - 4 - 17 - 25 = 362；右固定 122；输入 = 240（两行同宽）。
    assert!((wide.row_w - 362.0).abs() < 0.01, "行宽 362：{wide:?}");
    assert!((wide.input_w - 240.0).abs() < 0.01, "输入宽 240：{wide:?}");
    assert_eq!(wide.collapsed_h, 33.0, "折叠高 1+2+26+3+1=33");
    assert_eq!(wide.expanded_h, 62.0, "展开高 1+2+26+3+26+3+1=62");

    // 可用宽 360 → 卡宽 328（<334 隐藏 count；>=310 替换动作仍在；>=257 nav 在）。
    let compact = crate::view::find_card_layout(360.);
    assert!((compact.card_w - 328.0).abs() < 0.01, "{compact:?}");
    assert!(!compact.show_count && compact.show_nav && compact.show_replace_actions);
    assert!(compact.input_w > 0.0 && compact.input_w <= compact.row_w + 0.01);

    // 可用宽 300 → 卡宽 268（<310 隐藏替换动作；>=257 nav 仍在）。
    let narrow = crate::view::find_card_layout(300.);
    assert!((narrow.card_w - 268.0).abs() < 0.01, "{narrow:?}");
    assert!(!narrow.show_count && narrow.show_nav && !narrow.show_replace_actions);

    // 可用宽 240 → 卡宽 208（<257 隐藏 prev/next，替换动作也隐藏）。
    let tiny = crate::view::find_card_layout(240.);
    assert!((tiny.card_w - 208.0).abs() < 0.01, "{tiny:?}");
    assert!(!tiny.show_count && !tiny.show_nav && !tiny.show_replace_actions);
    assert!((tiny.input_w - tiny.row_w).abs() < 0.01, "nav/actions 隐藏后输入占满行宽");

    for w in [1000.0f32, 500.0, 360.0, 300.0, 240.0, 160.0, 80.0] {
        let l = crate::view::find_card_layout(w);
        assert!(l.card_w >= 0.0 && l.row_w >= 0.0 && l.input_w >= 0.0, "{w}: {l:?}");
        assert!(l.input_w <= l.row_w + 0.01, "{w}: 输入不得越行宽 {l:?}");
        assert!(l.collapsed_h <= l.expanded_h);
    }
}

/// 展开态几何：卡高 62、两行输入 wrapper 同宽同 x（= layout.input_w）、控件全在卡内且
/// 互不重叠；replace wrapper 内无 chips（chips 仅在 find wrapper 内）。
#[gpui::test]
fn find_card_expanded_geometry_two_rows_same_input_and_no_overlap(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);

    let card = cx.debug_bounds("find-bar").expect("卡片应渲染");
    let ed = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let layout = crate::view::find_card_layout(ed.size.width.as_f32());
    assert!(
        (card.size.height.as_f32() - layout.expanded_h).abs() < 1.5,
        "展开态卡高应 ≈{}（实际 {:.1}）：{card:?}",
        layout.expanded_h,
        card.size.height.as_f32()
    );
    assert!(
        (card.size.width.as_f32() - layout.card_w).abs() < 1.5,
        "展开态卡宽仍应 ≈{}：{card:?}",
        layout.card_w
    );

    let row2 = cx
        .debug_bounds("find-replace-row")
        .expect("替换行应渲染");
    let wrap1 = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("find 输入 wrapper 应渲染");
    let wrap2 = cx
        .debug_bounds("find-replace-input-wrap")
        .expect("replace 输入 wrapper 应渲染");
    let host1 = cx
        .debug_bounds("find-bar-input-host")
        .expect("find 输入 host 应渲染");
    let host2 = cx
        .debug_bounds("find-replace-input-host")
        .expect("replace 输入 host 应渲染");
    let toggle = cx
        .debug_bounds("find-toggle-replace-btn")
        .expect("折叠箭头应渲染");
    let close = cx.debug_bounds("find-close-btn").expect("关闭按钮应渲染");
    let prev = cx.debug_bounds("find-prev-btn").expect("上一项按钮应渲染");
    let next = cx.debug_bounds("find-next-btn").expect("下一项按钮应渲染");
    let count = cx.debug_bounds("find-count").expect("计数应渲染");
    let btn = cx
        .debug_bounds("find-replace-btn")
        .expect("替换按钮应渲染");
    let all = cx
        .debug_bounds("find-replace-all-btn")
        .expect("全部替换按钮应渲染");

    // 两行输入 wrapper 同宽同 x，且宽 = layout.input_w。
    assert!(
        (bounds_left(&wrap1) - bounds_left(&wrap2)).abs() < 0.6,
        "两行输入 wrapper 应同 x：row1={wrap1:?} row2={wrap2:?}"
    );
    assert!(
        (wrap1.size.width.as_f32() - wrap2.size.width.as_f32()).abs() < 0.6,
        "两行输入 wrapper 应同宽：row1={wrap1:?} row2={wrap2:?}"
    );
    assert!(
        (wrap1.size.width.as_f32() - layout.input_w).abs() < 1.5,
        "输入 wrapper 宽应 = layout.input_w（{:.1} vs {:.1}）",
        wrap1.size.width.as_f32(),
        layout.input_w
    );
    assert_input_host_fits(&host1, &wrap1, "expanded find input");
    assert_input_host_fits(&host2, &wrap2, "expanded replace input");

    // 所有控件在卡/行内 + 无重叠。
    for (id, b) in [
        ("row2", &row2),
        ("toggle", &toggle),
        ("close", &close),
        ("wrap1", &wrap1),
        ("wrap2", &wrap2),
        ("prev", &prev),
        ("next", &next),
        ("count", &count),
        ("replace", &btn),
        ("replace_all", &all),
    ] {
        assert_inside(b, &card, id);
    }
    assert_no_overlap(&toggle, &wrap1, "折叠箭头 vs row1 输入");
    assert_no_overlap(&toggle, &wrap2, "折叠箭头 vs row2 输入");
    assert_no_overlap(&wrap1, &wrap2, "row1 输入 vs row2 输入");
    assert_no_overlap(&wrap1, &count, "输入 vs 计数");
    assert_no_overlap(&count, &prev, "计数 vs 上一项");
    assert_no_overlap(&prev, &next, "上一项 vs 下一项");
    assert_no_overlap(&next, &close, "下一项 vs 关闭");
    assert_no_overlap(&wrap2, &btn, "row2 输入 vs 替换");
    assert_no_overlap(&btn, &all, "替换 vs 全部替换");
    assert_no_overlap(&btn, &close, "替换 vs 关闭");
    assert_no_overlap(&all, &close, "全部替换 vs 关闭");
    // 按钮 22 高（文本按钮）与图标 16 级 nav 22×22。
    assert!(
        (btn.size.height.as_f32() - 22.0).abs() < 0.6
            && (all.size.height.as_f32() - 22.0).abs() < 0.6,
        "替换/全部替换按钮应 h22：btn={btn:?} all={all:?}"
    );
    assert!(
        (btn.size.width.as_f32() - 46.0).abs() < 0.6
            && (all.size.width.as_f32() - 70.0).abs() < 0.6,
        "替换/全部替换固定宽 46/70（行尾不留溢出）：btn={btn:?} all={all:?}"
    );
    // chips 只在 find wrapper 内，不在 replace wrapper 内（replace wrapper 内无 chip 子元素）。
    let case = cx.debug_bounds("find-case-toggle").expect("Aa chip 应渲染");
    let whole = cx
        .debug_bounds("find-whole-word-toggle")
        .expect("ab chip 应渲染");
    let regex = cx.debug_bounds("find-regex-toggle").expect(".* chip 应渲染");
    for b in [&case, &whole, &regex] {
        assert_inside(b, &wrap1, "find chip");
    }
    assert!(
        bounds_bottom(&regex) <= bounds_top(&wrap2) + 0.5,
        "chips 属于 row1，不应落入 replace wrapper：regex={regex:?} wrap2={wrap2:?}"
    );
}

/// 窄窗响应式：300 宽（卡 268）隐藏 count 与替换动作、保留 nav；240 宽（卡 208）再隐藏
/// prev/next；两档均无溢出、输入仍可用（host 宽 >0 且不被裁）、关闭可点。
#[gpui::test]
fn find_card_narrow_responsive_hides_count_actions_nav_without_overflow(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);

    // —— 300 宽档：card 268（<334 隐藏 count；<310 隐藏替换动作；>=257 保留 nav）——
    cx.simulate_resize(size(px(300.), px(600.)));
    settle(cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    let card = cx.debug_bounds("find-bar").expect("卡片应渲染");
    let ed = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let layout = crate::view::find_card_layout(ed.size.width.as_f32());
    assert!(
        layout.card_w < 334.0 && layout.card_w >= 257.0,
        "300 宽档应落 compact 区间：{layout:?} ed_w={}",
        ed.size.width.as_f32()
    );
    assert!(
        !layout.show_count && layout.show_nav && !layout.show_replace_actions,
        "300 宽档应隐藏 count/替换动作、保留 nav：{layout:?}"
    );
    assert!(
        (card.size.width.as_f32() - layout.card_w).abs() < 1.5,
        "卡片实际宽应随可用宽收缩：card={card:?} layout={layout:?}"
    );
    assert_inside(&card, &ed, "窄窗卡片");
    assert!(
        cx.debug_bounds("find-count").is_none(),
        "300 宽档 <334 应隐藏 count"
    );
    let prev = cx.debug_bounds("find-prev-btn").expect("300 宽档应保留 prev");
    let next = cx.debug_bounds("find-next-btn").expect("300 宽档应保留 next");
    let toggle = cx
        .debug_bounds("find-toggle-replace-btn")
        .expect("300 宽档折叠箭头应渲染");
    let close = cx.debug_bounds("find-close-btn").expect("关闭按钮应渲染");
    let wrap1 = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("300 宽档 find 输入 wrapper 应渲染");
    let host1 = cx
        .debug_bounds("find-bar-input-host")
        .expect("300 宽档 find 输入 host 应渲染");
    let wrap2 = cx
        .debug_bounds("find-replace-input-wrap")
        .expect("300 宽档 replace 输入 wrapper 应渲染");
    let host2 = cx
        .debug_bounds("find-replace-input-host")
        .expect("300 宽档 replace 输入 host 应渲染");
    assert!(
        cx.debug_bounds("find-replace-row").is_some(),
        "300 宽档替换行仍应渲染"
    );
    assert!(
        cx.debug_bounds("find-replace-btn").is_none()
            && cx.debug_bounds("find-replace-all-btn").is_none(),
        "300 宽档 <310 应隐藏替换动作按钮"
    );
    assert!(
        (bounds_left(&wrap1) - bounds_left(&wrap2)).abs() < 0.6
            && (wrap1.size.width.as_f32() - wrap2.size.width.as_f32()).abs() < 0.6,
        "窄窗两行输入仍应同宽同 x：row1={wrap1:?} row2={wrap2:?}"
    );
    assert_input_host_fits(&host1, &wrap1, "300 宽 find input");
    assert_input_host_fits(&host2, &wrap2, "300 宽 replace input");
    assert!(
        host1.size.width.as_f32() >= 40.0,
        "300 宽档输入仍可用（host 宽 {:.1}）：{host1:?}",
        host1.size.width.as_f32()
    );
    for (id, b) in [
        ("toggle", &toggle),
        ("close", &close),
        ("wrap1", &wrap1),
        ("wrap2", &wrap2),
        ("prev", &prev),
        ("next", &next),
    ] {
        assert_inside(b, &card, id);
    }
    assert_no_overlap(&toggle, &wrap1, "窄窗 折叠箭头 vs 输入");
    assert_no_overlap(&wrap1, &prev, "窄窗 输入 vs prev");
    assert_no_overlap(&prev, &next, "窄窗 prev vs next");
    assert_no_overlap(&next, &close, "窄窗 next vs close");
    assert_no_overlap(&wrap1, &wrap2, "窄窗 row1 vs row2 输入");
    // 关闭仍可点。
    click_element(cx, "find-close-btn");
    let ed_handle = ed_of(&host, cx);
    assert!(
        !cx.update(|_, cx| ed_handle.read(cx).test_find_state().0),
        "窄窗关闭按钮应可点并关闭卡片"
    );

    // —— 240 宽档：card 208（<257 隐藏 prev/next + 替换动作；仅输入 + 箭头 + 关闭）——
    cx.simulate_resize(size(px(240.), px(600.)));
    settle(cx);
    let input2 = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input2);
    let card = cx.debug_bounds("find-bar").expect("240 宽档卡片应渲染");
    let ed = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let layout = crate::view::find_card_layout(ed.size.width.as_f32());
    assert!(
        layout.card_w < 257.0,
        "240 宽档应落 tiny 区间：{layout:?} ed_w={}",
        ed.size.width.as_f32()
    );
    assert!(
        !layout.show_count && !layout.show_nav && !layout.show_replace_actions,
        "240 宽档应隐藏 count/nav/替换动作：{layout:?}"
    );
    assert_inside(&card, &ed, "240 宽档卡片");
    for id in [
        "find-count",
        "find-prev-btn",
        "find-next-btn",
        "find-replace-btn",
        "find-replace-all-btn",
    ] {
        assert!(cx.debug_bounds(id).is_none(), "240 宽档应隐藏 {id}");
    }
    let toggle = cx
        .debug_bounds("find-toggle-replace-btn")
        .expect("240 宽档折叠箭头应渲染");
    let close = cx.debug_bounds("find-close-btn").expect("240 宽档关闭应渲染");
    let wrap1 = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("240 宽档 find 输入 wrapper 应渲染");
    let host1 = cx
        .debug_bounds("find-bar-input-host")
        .expect("240 宽档 find 输入 host 应渲染");
    let wrap2 = cx
        .debug_bounds("find-replace-input-wrap")
        .expect("240 宽档 replace 输入 wrapper 应渲染");
    let host2 = cx
        .debug_bounds("find-replace-input-host")
        .expect("240 宽档 replace 输入 host 应渲染");
    assert_input_host_fits(&host1, &wrap1, "240 宽 find input");
    assert_input_host_fits(&host2, &wrap2, "240 宽 replace input");
    assert!(
        host1.size.width.as_f32() >= 40.0,
        "240 宽档输入仍可用（host 宽 {:.1}）：{host1:?}",
        host1.size.width.as_f32()
    );
    assert!(
        (bounds_left(&wrap1) - bounds_left(&wrap2)).abs() < 0.6
            && (wrap1.size.width.as_f32() - wrap2.size.width.as_f32()).abs() < 0.6,
        "240 宽档两行输入仍同宽同 x"
    );
    for (id, b) in [
        ("toggle", &toggle),
        ("close", &close),
        ("wrap1", &wrap1),
        ("wrap2", &wrap2),
    ] {
        assert_inside(b, &card, id);
    }
    assert_no_overlap(&toggle, &wrap1, "240 宽档 折叠箭头 vs 输入");
    assert_no_overlap(&wrap1, &close, "240 宽档 输入 vs 关闭");
    assert_no_overlap(&wrap1, &wrap2, "240 宽档 row1 vs row2 输入");
    click_element(cx, "find-close-btn");
    assert!(
        !cx.update(|_, cx| ed_handle.read(cx).test_find_state().0),
        "240 宽档关闭仍可点"
    );
}

/// S3 交互：Ctrl+F 首开折叠（替换行/输入/按钮无 bounds）→ Ctrl+H 展开 + 焦点 replace →
/// 已开 Ctrl+F 保持展开且焦点 find → 关闭重开 Ctrl+F 复位折叠。
#[gpui::test]
fn find_ctrl_f_h_lifecycle_ui_bounds_and_focus(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha beta alpha");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);

    // Ctrl+F 首开：折叠，替换行/输入/按钮全部无 bounds，折叠箭头存在。
    let find_input = open_find(&host, cx);
    assert!(!cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(
        cx.debug_bounds("find-bar").is_some()
            && cx.debug_bounds("find-toggle-replace-btn").is_some()
            && cx.debug_bounds("find-replace-row").is_none()
            && cx.debug_bounds("find-replace-input-wrap").is_none()
            && cx.debug_bounds("find-replace-btn").is_none()
            && cx.debug_bounds("find-replace-all-btn").is_none(),
        "Ctrl+F 首开折叠：替换行全部无 bounds"
    );
    assert!(input_has_focus(&find_input, cx), "Ctrl+F 聚焦 find");

    // 已开 Ctrl+H（find 聚焦）→ 展开 + 切 replace + 替换行 bounds 出现。
    let (_find2, replace_input) = open_find_replace(&host, cx);
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(
        cx.debug_bounds("find-replace-row").is_some()
            && cx.debug_bounds("find-replace-input-wrap").is_some()
            && cx.debug_bounds("find-replace-btn").is_some()
            && cx.debug_bounds("find-replace-all-btn").is_some(),
        "Ctrl+H 展开后替换行全部有 bounds"
    );
    assert!(input_has_focus(&replace_input, cx), "find 聚焦 Ctrl+H → replace 聚焦");

    // 已开 Ctrl+F：保留展开态 + 替换行 bounds 仍在 + 聚焦 find。
    let _ = open_find(&host, cx);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "已开 Ctrl+F 保留展开态"
    );
    assert!(
        cx.debug_bounds("find-replace-row").is_some(),
        "已开 Ctrl+F 后替换行 bounds 仍在"
    );
    assert!(input_has_focus(&find_input, cx), "已开 Ctrl+F 聚焦 find");

    // 关闭（×）→ 重开 Ctrl+F：复位折叠、替换行无 bounds。
    click_element(cx, "find-close-btn");
    assert!(!cx.update(|_, cx| ed.read(cx).test_find_state().0));
    let _ = open_find(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "关闭后 Ctrl+F 重开复位折叠"
    );
    assert!(
        cx.debug_bounds("find-replace-row").is_none(),
        "重开折叠态替换行无 bounds"
    );
}

/// S3 交互：折叠箭头点击展开；replace 聚焦时点击收起回焦 find；再点展开。
#[gpui::test]
fn find_toggle_arrow_expands_collapses_and_refocuses_find(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let find_input = open_find(&host, cx);
    type_query(&host, cx, "aa", &find_input);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_row_visible()),
        "前置：折叠"
    );

    // 点击箭头 → 展开（替换行出现）。
    click_element(cx, "find-toggle-replace-btn");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "点击折叠箭头应展开替换行"
    );
    assert!(
        cx.debug_bounds("find-replace-row").is_some(),
        "展开后替换行应有 bounds"
    );

    // 聚焦 replace 输入框 → 点击箭头收起 → 焦点回 find。
    let replace_input = cx.update(|_, cx| {
        ed.read(cx)
            .test_find_replace_input()
            .cloned()
            .expect("replace 输入实体已创建")
    });
    cx.update(|window, cx| {
        let fh = replace_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    });
    settle(cx);
    assert!(input_has_focus(&replace_input, cx), "前置：replace 聚焦");
    click_element(cx, "find-toggle-replace-btn");
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "点击折叠箭头应收起替换行"
    );
    assert!(
        cx.debug_bounds("find-replace-row").is_none(),
        "收起后替换行无 bounds"
    );
    assert!(
        input_has_focus(&find_input, cx),
        "从 replace 聚焦点击收起 → 焦点回 find"
    );
    assert!(!input_has_focus(&replace_input, cx));

    // 再点击箭头 → 重新展开。
    click_element(cx, "find-toggle-replace-btn");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed())
            && cx.debug_bounds("find-replace-row").is_some(),
        "再次点击箭头应重新展开"
    );
}

/// 开关 chip / 替换按钮状态色纯函数：亮暗双主题下 active（accent 18% 底/60% 边/fg）、
/// 常态透明/弱化、hover（selected_bg）、pressed（pressed_bg）、按钮 disabled 置灰可区分。
#[test]
fn find_toggle_and_replace_button_colors_states_both_themes() {
    for colors in [
        ui::theme::Theme::light().colors,
        ui::theme::Theme::dark().colors,
    ] {
        let accent: Hsla = colors.accent.into();
        let active = crate::view::find_toggle_colors(true, false, false, &colors);
        let active_hover = crate::view::find_toggle_colors(true, true, false, &colors);
        let active_press = crate::view::find_toggle_colors(true, false, true, &colors);
        let off = crate::view::find_toggle_colors(false, false, false, &colors);
        let off_hover = crate::view::find_toggle_colors(false, true, false, &colors);
        let off_press = crate::view::find_toggle_colors(false, false, true, &colors);

        assert_eq!(active.fg, colors.fg.into(), "active 用前景色");
        assert_eq!(active.border, accent.opacity(0.60), "active 边 = accent 60%");
        assert!((active.bg.a - 0.18).abs() < 0.005, "active 底 = accent 18%：{:?}", active.bg);
        assert!(active_hover.bg.a > active.bg.a, "active hover 加深");
        assert!(active_press.bg.a > active_hover.bg.a, "active pressed 更深");
        assert_eq!(off.bg, gpui::transparent_black(), "off 常态透明底");
        assert_eq!(off.border, gpui::transparent_black(), "off 常态透明边");
        assert_eq!(off.fg, colors.fg_muted.into(), "off 用弱化前景");
        assert_eq!(off_hover.bg, colors.selected_bg.into(), "off hover = selected_bg");
        assert_eq!(off_press.bg, colors.pressed_bg.into(), "off pressed = pressed_bg");
        assert_ne!(active.bg, off.bg, "active/off 底可区分");
        assert_ne!(active.fg, off.fg, "active/off 前景可区分");

        let btn = crate::view::find_replace_button_colors(true, false, false, &colors);
        let btn_hover = crate::view::find_replace_button_colors(true, true, false, &colors);
        let btn_press = crate::view::find_replace_button_colors(true, false, true, &colors);
        let btn_off = crate::view::find_replace_button_colors(false, false, false, &colors);
        let btn_off_hover =
            crate::view::find_replace_button_colors(false, true, false, &colors);
        assert_eq!(btn.bg, colors.selected_bg.into(), "按钮常态 = selected_bg");
        assert_eq!(btn.fg, colors.fg.into());
        assert!((btn_hover.bg.a - 0.18).abs() < 0.005, "按钮 hover = accent 18%");
        assert!((btn_press.bg.a - 0.28).abs() < 0.005, "按钮 pressed = accent 28%");
        assert_eq!(btn_off.bg, gpui::transparent_black(), "禁用透明底");
        assert_eq!(btn_off.fg, colors.fg_disabled.into(), "禁用置灰");
        assert_eq!(btn_off_hover.bg, btn_off.bg, "禁用 hover 不变（不误给强调）");
    }
}

/// 计数无匹配错误谓词接到视图：空查询不红；0 匹配「无匹配」红；有匹配不红；文案不变。
#[gpui::test]
fn find_no_match_error_flag_tracks_predicate(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_no_match_error()),
        "空查询不判无匹配错误"
    );
    type_query(&host, cx, "zzz", &input);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_no_match_error()),
        "稳定 0 匹配应判无匹配错误"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "无匹配",
        "文案保持「无匹配」"
    );
    type_query(&host, cx, "aa", &input);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_no_match_error()),
        "有匹配不判错误"
    );
}

/// 展开态 tooltip 位置：统一锚在悬停按钮（下一项）上方居中，不随展开卡高变化。
#[gpui::test]
fn find_tip_position_above_next_button_in_expanded_card(cx: &mut TestAppContext) {
    let (host, cx) = open_top_offset(cx, "aa bb aa");
    let ed = ed_of_offset(&host, cx);
    focus_offset(&host, cx);
    let input = open_replace_offset(&host, cx);
    type_query_offset(&host, cx, "aa", &input);
    let b = cx.debug_bounds("find-next-btn").expect("下一项按钮应渲染");
    let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        Some((crate::view::FindBtn::Next, false)),
        "悬停进入 → 延迟未到"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    let tip = cx.debug_bounds("find-tip").expect("提示浮层应渲染");
    assert_tip_above_btn(&tip, &b, "展开态 Next", None);
}

/// P2-UI 回归（用户实测「显示文字不同时输入框文本左右弹」）：`find-count` 状态区必须
/// 固定宽度——右锚卡片的整卡宽一旦随状态文案（无匹配 ≈36px vs i/N ≈20px vs 大计数）变化，
/// 卡片左缘即左右漂移、输入框文本抖动。修后两态下输入框位置与卡片宽逐像素一致。
#[gpui::test]
fn find_count_fixed_width_keeps_input_position_stable(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_find(&host, cx);

    // 「无匹配」（CJK 全宽 ≈36px，比 i/N ≈20px 宽）→ 修前会让卡片比 i/N 更宽。
    type_query(&host, cx, "zzz", &input);
    let none_x = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("input-wrap 应渲染")
        .origin
        .x;
    let none_card = cx.debug_bounds("find-bar").expect("卡片应渲染").size.width;

    // 切换成有匹配 → 计数态（i/N）。
    type_query(&host, cx, "aa", &input);
    let some_x = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("input-wrap 应渲染")
        .origin
        .x;
    let some_card = cx.debug_bounds("find-bar").expect("卡片应渲染").size.width;

    let (a, b) = (none_x.as_f32(), some_x.as_f32());
    assert!(
        (a - b).abs() < 0.5,
        "输入框位置不得随状态文案漂移（find-count 固定宽）：无匹配左缘={a} vs i/N 左缘={b}"
    );
    let (a, b) = (none_card.as_f32(), some_card.as_f32());
    assert!(
        (a - b).abs() < 0.5,
        "卡片宽不得随状态文案变化（find-count 固定宽）：无匹配={a} vs i/N={b}"
    );
}

/// ↑↓ 按钮点击 = Shift+Enter/Enter 的鼠标等价通道：导航走同一条 `find_step`，且点击后
/// 输入框**保持/恢复焦点**（连续查找不丢输入）。
#[gpui::test]
fn find_buttons_navigate_and_keep_input_focus(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(0..2),
        "首个匹配为当前"
    );

    // ↓（下一项）：0 → 1（第 2 个 aa @ 6..8），等价 Enter。
    click_element(cx, "find-next-btn");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(6..8),
        "↓ 应导航到下一个匹配（等价 Enter）"
    );
    // 点击后输入框仍持焦（连续查找）。
    let focused = cx.update(|window, cx| {
        let i = input.read(cx).focus_handle(cx);
        window.focused(cx) == Some(i)
    });
    assert!(focused, "点击 ↓ 后输入框应保持/恢复焦点");

    // ↑（上一项）：1 → 0，等价 Shift+Enter。
    click_element(cx, "find-prev-btn");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(0..2),
        "↑ 应导航到上一个匹配（等价 Shift+Enter）"
    );
}

/// ×（关闭按钮）= Esc：关卡片清高亮、焦点还编辑器。
#[gpui::test]
fn find_close_button_equals_esc(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_state().1),
        "输入后有高亮"
    );

    click_element(cx, "find-close-btn");
    let (open, vis, n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().0,
            e.test_find_state().1,
            e.test_find_state().2,
            e.test_find_state().3,
        )
    });
    assert!(
        !open && !vis && n == 0 && cur.is_none(),
        "× 应关闭卡片并清高亮"
    );
    let focused = cx.update(|window, cx| {
        let fh = ed.read(cx).focus_handle();
        window.focused(cx) == Some(fh)
    });
    assert!(focused, "× 关闭后焦点归还编辑器");
    let _ = input;
}

/// 0 匹配 / 空状态：↑↓ 按钮置灰、点击不动作不崩（只读状态不变），关闭恒可用。
#[gpui::test]
fn find_buttons_disabled_on_no_match_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc def ghi");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "zzz", &input);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");

    let head0 = cx.update(|_, cx| ed.read(cx).selection().head());
    click_element(cx, "find-prev-btn");
    click_element(cx, "find-next-btn");
    let head1 = cx.update(|_, cx| ed.read(cx).selection().head());
    assert_eq!(head0, head1, "0 匹配时 ↑↓ 点击不动作（不崩）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        None,
        "0 匹配时无当前命中"
    );

    // 关闭仍可用。
    click_element(cx, "find-close-btn");
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_state().0),
        "0 匹配时关闭仍可用"
    );
    let _ = input;
}

/// 悬停提示显隐：按钮 hover 进入 → 登记悬停、延迟（FIND_TIP_DELAY_MS）未到不显示；
/// 时钟推进到点仍悬停 → 显示中文提示小浮层；移出 → 立即消失。
#[gpui::test]
fn find_button_hover_tooltip_shows_after_delay_and_hides(cx: &mut TestAppContext) {
    let (host, cx) = open_top_offset(cx, "aa bb aa");
    let ed = ed_of_offset(&host, cx);
    focus_offset(&host, cx);
    let input = open_find_offset(&host, cx);
    type_query_offset(&host, cx, "aa", &input);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        None,
        "初始无悬停提示"
    );

    // 悬停「下一项」按钮中心 → 登记按钮、延迟未到不显示。
    let b = cx.debug_bounds("find-next-btn").expect("下一项按钮应渲染");
    let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        Some((crate::view::FindBtn::Next, false)),
        "进入悬停 → 登记按钮、延迟未到不显示"
    );
    assert!(
        cx.debug_bounds("find-tip").is_none(),
        "延迟未到 → 提示浮层不渲染"
    );

    // 时钟推进到点（>FIND_TIP_DELAY_MS）→ 显示提示 小浮层。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        Some((crate::view::FindBtn::Next, true)),
        "延迟到点仍悬停 → 显示提示"
    );
    let tip = cx.debug_bounds("find-tip").expect("提示小浮层应渲染");
    assert_tip_above_btn(&tip, &b, "折叠态 Next", None);

    // 按钮内移动（不换钮/不离开）→ 浮层位置不变（锚定按钮盒，不随光标漂移）。
    let moved = point(px(b.origin.x.as_f32() + 4.0), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(moved, MouseButton::Left, Modifiers::default());
    settle(cx);
    let tip_moved = cx.debug_bounds("find-tip").expect("提示小浮层应仍在");
    assert!(
        (tip_moved.origin.x.as_f32() - tip.origin.x.as_f32()).abs() < 1.0
            && (tip_moved.origin.y.as_f32() - tip.origin.y.as_f32()).abs() < 1.0,
        "光标在按钮内移动后 tip 应固定不动：p0={:?} p1={:?}",
        tip.origin,
        tip_moved.origin
    );

    // 移出按钮（到编辑区空白）→ 提示立即消失。
    cx.simulate_mouse_move(
        point(px(10.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        None,
        "移出 → 提示立即消失"
    );
    assert!(cx.debug_bounds("find-tip").is_none(), "移出 → 提示浮层移除");
    let _ = input;
}

/// 开关 chip（Aa / ab / .*）悬停提示：与按钮共用同一套 400ms 延迟 / 移出即隐 /
/// 换目标旧 timer 不串台；文案为对应中文提示，浮层沿用 `find-tip` 且不改焦点/开关态。
#[gpui::test]
fn find_toggle_hover_tooltip_delay_hide_and_switch_targets(cx: &mut TestAppContext) {
    use crate::view::FindToggle;
    let (host, cx) = open_top_offset(cx, "aa bb aa");
    let ed = ed_of_offset(&host, cx);
    focus_offset(&host, cx);
    let input = open_find_offset(&host, cx);
    type_query_offset(&host, cx, "aa", &input);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        None,
        "初始无提示文案"
    );

    let hover_center = |cx: &mut VisualTestContext, id: &'static str| {
        let b = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} 应渲染"));
        let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
        cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
        settle(cx);
    };

    // Aa：进入未到 400ms 不显示；到点显示「区分大小写」+ find-tip 浮层。
    hover_center(cx, "find-case-toggle");
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        Some(false),
        "进入 Aa → 登记、延迟未到"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        None,
        "延迟未到无提示文案"
    );
    assert!(cx.debug_bounds("find-tip").is_none(), "延迟未到浮层不渲染");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        Some(false),
        "350ms < 400ms 仍不显示"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        Some(true),
        "到点仍悬停 Aa → 显示"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        Some("区分大小写"),
        "Aa 提示文案"
    );
    let tip = cx.debug_bounds("find-tip").expect("find-tip 浮层应渲染");
    let case_btn = cx.debug_bounds("find-case-toggle").expect("Aa chip 应渲染");
    assert_tip_above_btn(&tip, &case_btn, "折叠态 Aa", None);
    assert!(
        input_has_focus(&input, cx),
        "hover toggle 不应改变输入框焦点"
    );
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_case_sensitive()),
        "hover 不应翻转开关"
    );

    // 移出按钮（到编辑区空白）→ 提示立即消失。
    cx.simulate_mouse_move(
        point(px(10.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        None,
        "移出 → 悬停立即清空"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        None,
        "移出 → 提示文案立即隐藏"
    );
    assert!(cx.debug_bounds("find-tip").is_none(), "移出 → 提示浮层移除");

    // 直接 Aa → ab：旧 Aa timer 到点不得误显/残留；ab 自身到点后显示「全字匹配」。
    hover_center(cx, "find-case-toggle");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        Some(false),
        "Aa 200ms 未显示"
    );
    hover_center(cx, "find-whole-word-toggle");
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::WholeWord)),
        Some(false),
        "换到 ab → 登记新目标、延迟未到"
    );
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        None,
        "旧 Aa 悬停已清"
    );
    // 推进 250ms（200+250=450 > Aa 旧 timer 的 400ms 到点时刻）：旧 timer 不得误显。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::WholeWord)),
        Some(false),
        "旧 timer 到点不得误显新目标"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        None,
        "旧 timer 不得触发提示文案"
    );
    assert!(cx.debug_bounds("find-tip").is_none(), "旧 timer 不得渲染浮层");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::WholeWord)),
        Some(true),
        "ab 自身 400ms 到点显示"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        Some("全字匹配"),
        "ab 提示文案"
    );
    let tip_ab = cx.debug_bounds("find-tip").expect("ab tip 浮层应渲染");
    let ab_btn = cx
        .debug_bounds("find-whole-word-toggle")
        .expect("ab chip 应渲染");
    assert_tip_above_btn(&tip_ab, &ab_btn, "ab", None);
    assert!(
        (tip_ab.origin.x.as_f32() - tip.origin.x.as_f32()).abs() > 1.0,
        "从 Aa 切到 ab 后 tip 水平位置应跟随新按钮移动：tip_aa={:?} tip_ab={:?}",
        tip.origin,
        tip_ab.origin
    );

    // 直接 ab → .*（已显示态换目标）：立即隐藏旧文案、重新计时后显示「使用正则表达式」。
    hover_center(cx, "find-regex-toggle");
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Regex)),
        Some(false),
        "换到 .* → 登记、立即清 shown"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        None,
        "换目标立即隐藏旧文案"
    );
    assert!(cx.debug_bounds("find-tip").is_none(), "换目标浮层移除");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Regex)),
        Some(true),
        ".* 到点显示"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_label()),
        Some("使用正则表达式"),
        ".* 提示文案"
    );
    let tip_regex = cx.debug_bounds("find-tip").expect(".* tip 浮层应渲染");
    let regex_btn = cx
        .debug_bounds("find-regex-toggle")
        .expect(".* chip 应渲染");
    assert_tip_above_btn(&tip_regex, &regex_btn, ".*", None);
    assert!(
        (tip_regex.origin.x.as_f32() - tip_ab.origin.x.as_f32()).abs() > 1.0,
        "从 ab 切到 .* 后 tip 水平位置应跟随新按钮移动：ab={:?} regex={:?}",
        tip_ab.origin,
        tip_regex.origin
    );
    let _ = input;
}

/// 展开态 toggle tip 位置：锚在悬停按钮（Aa）上方居中，不随展开卡高变化。
#[gpui::test]
fn find_toggle_hover_tip_above_case_toggle_in_expanded_card(cx: &mut TestAppContext) {
    use crate::view::FindToggle;
    let (host, cx) = open_top_offset(cx, "aa bb aa");
    let ed = ed_of_offset(&host, cx);
    focus_offset(&host, cx);
    let input = open_replace_offset(&host, cx);
    type_query_offset(&host, cx, "aa", &input);
    let b = cx.debug_bounds("find-case-toggle").expect("Aa chip 应渲染");
    let p = point(px(b.center().x.as_f32()), px(b.center().y.as_f32()));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    settle(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed
            .read(cx)
            .test_find_toggle_tip_state(FindToggle::Case)),
        Some(true),
        "展开态 Aa 到点显示"
    );
    let tip = cx.debug_bounds("find-tip").expect("提示浮层应渲染");
    assert_tip_above_btn(&tip, &b, "展开态 Aa", None);
    let _ = input;
}

/// 全目标覆盖：Prev/Next/Close/Aa/ab/.* 的 tip 均锚在各自按钮上方居中；Close 靠窗口
/// 右缘时 tip 不越出窗口（6px snap 边距内）且仍在按钮上方。
#[gpui::test]
fn find_tip_anchors_above_every_target_and_close_stays_in_window(cx: &mut TestAppContext) {
    let (host, cx) = open_top_offset(cx, "aa bb aa");
    focus_offset(&host, cx);
    let input = open_find_offset(&host, cx);
    type_query_offset(&host, cx, "aa", &input);
    let viewport_w = cx.update(|window, _| window.viewport_size().width.as_f32());

    for id in ["find-prev-btn", "find-next-btn"] {
        let (btn, tip) = hover_and_wait_tip(cx, id);
        assert_tip_above_btn(&tip, &btn, id, None);
    }
    // Close 贴窗口右缘：允许横向 6px window snap，tip 必须留在窗口内且仍在按钮上方。
    let (close_btn, close_tip) = hover_and_wait_tip(cx, "find-close-btn");
    assert_tip_above_btn(&close_tip, &close_btn, "find-close-btn", Some(viewport_w));
    for id in [
        "find-case-toggle",
        "find-whole-word-toggle",
        "find-regex-toggle",
    ] {
        let (btn, tip) = hover_and_wait_tip(cx, id);
        assert_tip_above_btn(&tip, &btn, id, None);
    }
    let _ = input;
}

/// 三条 toggle 提示文案纯断言（不改既有按钮文案）。
#[test]
fn find_toggle_tip_labels_match_expected_copy() {
    use crate::view::FindToggle;
    assert_eq!(FindToggle::Case.tip_label(), "区分大小写");
    assert_eq!(FindToggle::WholeWord.tip_label(), "全字匹配");
    assert_eq!(FindToggle::Regex.tip_label(), "使用正则表达式");
}

/// Esc 关条后残留防抖任务（200ms 未到期的 `schedule_find_debounce`）到期**不得复活
/// 高亮**（镜像 goto_flush 的 open 守卫；`close_bar` 不清 scan_epoch，真实定时器会触发
/// 该竞态——fake 执行器测不到，此处用 advance_clock 推进真实 spawn 的 timer）。
#[gpui::test]
fn find_debounce_after_esc_does_not_revive_highlight(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    // 输入 "aa" → 走**真实防抖**（`schedule_find_debounce`；不手动 `test_find_scan_now`）。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("aa", window, scx));
    });
    settle(cx);
    // 防抖（200ms）尚未到期 → Esc 关条。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    // 推进时钟到防抖到期 → 残留任务触发（若缺守卫会 `find_scan_land` 复活高亮）。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    settle(cx);
    let (open, vis, n, cur, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(
        !open && !vis && n == 0 && cur.is_none(),
        "Esc 关条后防抖到期不得复活高亮（open={open} vis={vis} n={n} cur={cur:?}）"
    );
    let _ = input;
}

/// find 导航（F3/Enter/↑↓ 共用 `find_step`）后发出 SelectionChanged：宿主状态栏
/// `Ln x, Col y` 即时跟随（对齐 goto_flush 用 `set_selection_range` 的 emit 姿势）。
#[gpui::test]
fn find_step_emits_selection_changed(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa cc aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    // 订阅编辑器 SelectionChanged 事件计数（订阅后再驱动导航，只数 find_step 触发的一次；
    // 必须 `.detach()` 保活，否则 Subscription drop 即退订）。
    let seen = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let seen2 = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(
            &ed,
            move |_emitter, _ev: &crate::editor::EditorEvent, _cx| {
                seen2.set(seen2.get() + 1);
            },
        )
        .detach();
    });
    // Enter（find_next）→ find_step 导航到下一个匹配（emit 可能在效果刷新区间投递）。
    let head0 = cx.update(|_, cx| ed.read(cx).selection().head());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    let head1 = cx.update(|_, cx| ed.read(cx).selection().head());
    assert_ne!(
        head0, head1,
        "find_next 应移动光标（set_selection_range 路径）"
    );
    let got = seen.get();
    assert_eq!(got, 1, "find_step 应发出一次 SelectionChanged（got={got}）");
    // Shift+Enter（find_prev）→ 再发一次。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    settle(cx);
    let got = seen.get();
    assert_eq!(got, 2, "find_prev 也应发 SelectionChanged（got={got}）");
    let _ = input;
}

// ---------------------------------------------------------------------------
// find 功能切片 B：正则/大小写开关 + 单处/全部替换（view 层接线 + 撤销链）
// ---------------------------------------------------------------------------

/// 驱动替换输入框文本变化（等同用户打字 → Change 订阅把替换串写进状态，settle 后落地）。
fn type_replace(host: &Entity<Host>, cx: &mut VisualTestContext, text: &str) {
    let ed = ed_of(host, cx);
    cx.update(|window, cx| {
        let input = ed.read(cx).test_find_replace_input().cloned().unwrap();
        input.update(cx, |s, scx| s.set_value(text, window, scx));
    });
    settle(cx);
}

/// 判别式·正则开关：默认字面「a.c」不命中 abc；切正则后立即重扫命中、计数刷新。
/// 撤掉开关接线（恒按字面量）→ 切正则后仍 0 命中 → 红。
#[gpui::test]
fn find_toggle_regex_discriminates(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc abc");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "a.c", &input);
    let ed = ed_of(&host, cx);
    let (n, re) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_regex())
    });
    assert_eq!((n, re), (0, false), "字面 a.c 不命中 abc，正则默认关");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");

    // 切正则 → 立即重扫：命中 2、首个为当前。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    let (n, cur, re) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_current_range(),
            e.test_find_regex(),
        )
    });
    assert!(re, "正则开关应已打开");
    assert_eq!(n, 2, "正则 a.c 命中两处 abc");
    assert_eq!(cur, Some(0..3), "首个匹配为当前");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "1/2");

    // 再切回 → 立即重扫回 0。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    let (n, re) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_regex())
    });
    assert_eq!((n, re), (0, false), "切回字面 → 恢复不命中");
    let _ = input;
}

/// 判别式·大小写开关：默认忽略大小写命中 2；切开关后区分大小写只命中「abc」。
/// 撤掉开关接线（恒忽略大小写）→ 切后仍 2 → 红。
#[gpui::test]
fn find_toggle_case_sensitive_discriminates(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc ABC");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "abc", &input);
    let ed = ed_of(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        2,
        "默认忽略大小写命中 2"
    );

    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_case(ecx)));
    settle(cx);
    let (n, cs, ms) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_case_sensitive(),
            e.test_find_matches(),
        )
    });
    assert!(cs, "大小写开关应已打开");
    assert_eq!(n, 1, "区分大小写只命中「abc」");
    assert_eq!(ms, vec![0..3], "唯一命中在 0..3");
    let _ = input;
}

/// 判别式·整词开关：默认子串匹配命中 3（含 "fooBar" 内嵌）；切整词后只命中独立词 2
/// （"fooBar" 内嵌被词边界滤掉）。撤掉整词后滤接线（恒子串）→ 切后仍 3 → 红。
#[gpui::test]
fn find_toggle_whole_word_discriminates(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo fooBar foo bar");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    let ed = ed_of(&host, cx);
    let (n0, ww0, ms0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_whole_word(),
            e.test_find_matches(),
        )
    });
    assert_eq!(
        (n0, ww0),
        (3, false),
        "整词默认关 → 子串命中 3（含 fooBar）"
    );
    assert_eq!(
        ms0,
        vec![0..3, 4..7, 11..14],
        "命：'foo'@0、'fooBar' 内嵌@4、'foo bar' 的 'foo'@11"
    );

    // 切整词（测试探针，等价「ab」按钮点击）→ 立即重扫：fooBar 内嵌被滤 → 2。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_whole_word(ecx)));
    settle(cx);
    let (n1, ww1, ms1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_whole_word(),
            e.test_find_matches(),
        )
    });
    assert!(ww1, "整词开关应已打开");
    assert_eq!(n1, 2, "整词开 → fooBar 内嵌被滤（剩独立 'foo' 两处）");
    assert_eq!(
        ms1,
        vec![0..3, 11..14],
        "整词独立 'foo' 两处（4..7 内嵌被滤）"
    );

    // 再切回（整词关）→ 恢复 3。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_whole_word(ecx)));
    settle(cx);
    let n2 = cx.update(|_, cx| ed.read(cx).test_find_state().2);
    assert_eq!(n2, 3, "切回整词关 → 恢复子串命中 3");
    let _ = input;
}

/// 判别式·「ab」整词开关的**真实卡片点击**接线（同正则/大小写 toggle 的 UI 路径）：
/// 点击元素翻转 + 立即重扫 + 按钮存在。
#[gpui::test]
fn find_whole_word_toggle_button_wires_ui(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo fooBar foo bar");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    let ed = ed_of(&host, cx);

    // 「ab」整词按钮应渲染（id 稳定）。
    assert!(
        cx.debug_bounds("find-whole-word-toggle").is_some(),
        "「ab」整词开关按钮应渲染"
    );
    // 点击 → 整词开 + 命中收窄（fooBar 内嵌滤掉）。
    click_element(cx, "find-whole-word-toggle");
    let (n, ww) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_whole_word())
    });
    assert!(ww, "点击「ab」应打开整词开关");
    assert_eq!(n, 2, "整词开 → 独立 'foo' 2 处");
    let _ = input;
}

/// 整词开关对「全部替换」同步生效：整词开 → 只替换独立词（嵌入式不被替换）。
#[gpui::test]
fn find_reduce_whole_word_applies_to_replace_all(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo fooBar foo");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "foo", &input);
    let ed = ed_of(&host, cx);
    // 切整词 + 全部替换 → 只替换两处独立 foo（fooBar 内嵌 4..7 不动）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_whole_word(ecx)));
    settle(cx);
    type_replace(&host, cx, "x");
    click_element(cx, "find-replace-all-btn");
    let after = cx.update(|_, cx| ed.read(cx).text_string());
    assert_eq!(
        after, "x fooBar x",
        "整词开 → 替换只命中独立 foo，fooBar 内嵌保留（after={after:?}）"
    );
    let _ = input;
}

/// 开关 + 替换按钮的**卡片点击**接线（真实 UI 路径）：点击 toggle 元素翻转立即重扫、
/// 点击替换元素执行替换。
#[gpui::test]
fn find_card_toggles_and_replace_buttons_wire_ui(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc ABC");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "abc", &input);
    let ed = ed_of(&host, cx);

    // 点击「~Aa」大小写开关 → 命中收窄到 1。
    click_element(cx, "find-case-toggle");
    let (n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_current_range())
    });
    assert_eq!((n, cur), (1, Some(0..3)), "点击大小写开关 → 只命中「abc」");
    assert!(
        input_has_focus(&input, cx),
        "点击内嵌 chip 后应回焦 find 输入框（不丢输入/IME）"
    );

    // 点击「替换」按钮：单处替换当前命中（0..3 "abc" → "x"），前进到下一匹配。
    type_replace(&host, cx, "x");
    click_element(cx, "find-replace-btn");
    let (text, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.text_string(), e.test_find_current_range())
    });
    assert_eq!(text, "x ABC", "单处替换只改当前命中");
    assert_eq!(cur, None, "替换后「x ABC」中无「abc」匹配 → 无下一匹配");
    let _ = input;
}

/// 判别式·内嵌 `.*` 正则 chip 的真实 UI 点击：点击翻转 + 立即重扫 + 回焦 find 输入框。
#[gpui::test]
fn find_regex_chip_click_wires_ui_and_keeps_find_focus(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc abc");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "a.c", &input);
    let ed = ed_of(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        0,
        "字面 a.c 不命中 abc"
    );
    assert!(
        cx.debug_bounds("find-regex-toggle").is_some(),
        ".* 正则 chip 应渲染"
    );
    click_element(cx, "find-regex-toggle");
    let (n, re) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_regex())
    });
    assert!(re, "点击 .* chip 应打开正则开关");
    assert_eq!(n, 2, "正则 a.c 命中两处 abc");
    assert!(
        input_has_focus(&input, cx),
        "点击 .* chip 后应保持/恢复 find 输入焦点"
    );
}

/// 单处替换：只改当前命中一处、替换后前进到下一匹配、undo 恢复原文。
#[gpui::test]
fn find_replace_current_single_advance_and_undo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");

    click_element(cx, "find-replace-btn");
    let ed = ed_of(&host, cx);
    let (text, cur, n, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.test_find_current_range(),
            e.test_find_state().2,
            e.test_find_status(),
        )
    });
    assert_eq!(text, "b aa aa", "单处替换只改当前命中一处");
    assert_eq!(cur, Some(2..4), "替换后前进到下一匹配（2..4）");
    assert_eq!(n, 2, "剩余 2 个匹配");
    assert_eq!(status, "1/2", "当前 = 替换后的下一匹配（第 1/2）");

    // 撤销：一次 ctrl-z 恢复原文。
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "aa aa aa", "一次 undo 恢复原文");
    let _ = input;
}

/// P2-1 判别式·单处替换 after-last 回绕（对齐 VSCode `findModel.replace` →
/// `_getNextMatch` / `model.findNextMatch` 在搜索范围末后回绕首匹配）：
/// selection 在末匹配之后点替换 → 仅选中首匹配、不改文本；再点才替换并前进。
/// 判别红：撤回 `move_after(..., false)` → 首次点击 no-op（选区不发/文本不动）→ 首断言红。
#[gpui::test]
fn find_replace_current_after_last_wraps_to_first_match(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    let ed = ed_of(&host, cx);
    // 光标放在末匹配（5..7）之后（文档尾 8..8）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(8)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        8..8,
        "前置：selection 在末匹配之后"
    );

    click_element(cx, "find-replace-btn");
    let (text1, sel1, cur1, n1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.selection().range(),
            e.test_find_current_range(),
            e.test_find_state().2,
        )
    });
    assert_eq!(
        text1, "aa aa aa",
        "selection 在末匹配之后 → 首次点击只选中首匹配，不改文本"
    );
    assert_eq!(sel1, 0..2, "回绕选中首匹配 0..2");
    assert_eq!(cur1, Some(0..2), "current = 首匹配");
    assert_eq!(n1, 3, "匹配未变");

    click_element(cx, "find-replace-btn");
    let (text2, sel2, cur2, n2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.selection().range(),
            e.test_find_current_range(),
            e.test_find_state().2,
        )
    });
    assert_eq!(text2, "b aa aa", "第二次点击才替换首匹配");
    assert_eq!(cur2, Some(2..4), "替换后前进到下一匹配 2..4");
    assert_eq!(sel2, 2..4, "选区 = 下一匹配");
    assert_eq!(n2, 2, "剩余 2 处匹配");
    let _ = input;
}

/// 全部替换（判别式：不受 FIND_MATCH_CAP=200 上限）+ 一次 undo 全恢复 + 计数归 0。
/// 构造 300 处匹配；撤掉 cap=None 改回 200 → 只替换前 200 处 → 文本残留 'a' → 红。
#[gpui::test]
fn find_replace_all_ignores_cap_and_undo_restores(cx: &mut TestAppContext) {
    let orig = "ab".repeat(300);
    let (host, cx) = open(cx, &orig);
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "ab", &input);
    type_replace(&host, cx, "z");

    click_element(cx, "find-replace-all-btn");
    let ed = ed_of(&host, cx);
    let after = cx.update(|_, cx| ed.read(cx).text_string());
    assert!(
        !after.contains('a'),
        "全部替换必须替换全部 300 处（cap=None）；残留 'a' 说明被 FIND_MATCH_CAP 截断"
    );
    assert_eq!(after, "z".repeat(300));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        0,
        "替换全部后匹配归 0"
    );

    // 一次 undo 全恢复（整批 = 单撤销单元）。
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(
        editor_text(&host, cx),
        orig,
        "一次 undo 应恢复全部 300 处原文"
    );
    let _ = input;
}

/// 单处替换 + 全部替换在空替换串（删除匹配）下亦成立。
#[gpui::test]
fn find_replace_empty_string_deletes_matches(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "");
    let ed = ed_of(&host, cx);
    // 空替换串：全部替换删除全部匹配（含中间空格规整为「bb」两侧空格合流）。
    click_element(cx, "find-replace-all-btn");
    let after = cx.update(|_, cx| ed.read(cx).text_string());
    assert!(
        !after.contains("aa"),
        "空替换串应删除全部匹配（after={after:?}）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        0,
        "删除全部匹配后计数归 0"
    );
    // 空替换串单处替换：只删当前匹配一处（撤销全部替换后验证恢复）。
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "aa bb aa", "一次 undo 恢复原文");
    let _ = input;
}

/// 0 匹配：「替换」「全部替换」点击 no-op、不 panic、文本不变；计数「无匹配」照旧。
#[gpui::test]
fn find_replace_zero_matches_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc def");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "zzz", &input);
    let ed = ed_of(&host, cx);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");
    type_replace(&host, cx, "x");
    click_element(cx, "find-replace-btn");
    click_element(cx, "find-replace-all-btn");
    assert_eq!(
        editor_text(&host, cx),
        "abc def",
        "0 匹配 → 单处/全部替换 no-op 不 panic"
    );
    let _ = input;
}

/// 只读文档（S3 新行为）：Ctrl+F 仍打开折叠 find（替换行/折叠箭头均隐藏，不是只禁用）；
/// Ctrl+H 不展开/无替换行/无 toggle；`find_replace_allowed` false；程序化单处/全部替换
/// 均 no-op（文本不变）。
#[gpui::test]
fn find_replace_readonly_disabled_and_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa");
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_readonly(true)));
    settle(cx);

    // 只读 Ctrl+F：仍打开 find、折叠态、无替换行/按钮/折叠箭头。
    let input = open_find(&host, cx);
    assert!(
        cx.debug_bounds("find-bar").is_some(),
        "只读 Ctrl+F 仍应打开 find 卡片"
    );
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "只读 Ctrl+F 折叠替换行"
    );
    for id in [
        "find-toggle-replace-btn",
        "find-replace-row",
        "find-replace-input-wrap",
        "find-replace-btn",
        "find-replace-all-btn",
    ] {
        assert!(
            cx.debug_bounds(id).is_none(),
            "只读态 {id} 应隐藏（无 bounds，而不是只禁用）"
        );
    }

    // 只读 Ctrl+H：不展开、无替换行/箭头、仍聚焦 find。
    let (find_input, replace_input) = open_find_replace(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "只读 Ctrl+H 不展开替换行"
    );
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_row_visible()),
        "只读替换行渲染谓词为 false"
    );
    assert!(
        cx.debug_bounds("find-toggle-replace-btn").is_none()
            && cx.debug_bounds("find-replace-row").is_none(),
        "只读 Ctrl+H 后仍无折叠箭头与替换行"
    );
    assert!(input_has_focus(&find_input, cx), "只读 Ctrl+H 聚焦 find");
    assert!(!input_has_focus(&replace_input, cx));

    // 查询有匹配后：替换允许谓词仍 false，程序化单处/全部替换均 no-op。
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_allowed()),
        "只读 → 替换按钮应禁用（find_replace_allowed=false）"
    );
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| {
            e.test_find_replace_current(ecx);
            e.test_find_replace_all(ecx);
        });
    });
    settle(cx);
    assert_eq!(
        editor_text(&host, cx),
        "aa aa",
        "只读 → 单处/全部替换均不得落编辑"
    );
}

/// Ctrl+Shift+H = 全部替换：find 条打开时对该文档有效；关条后 no-op（防误伤当前文档）。
#[gpui::test]
fn find_ctrl_shift_h_replace_all_when_open(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "前置：Ctrl+F 折叠替换行（行2 实体仍可全部替换）"
    );
    // 折叠态：替换行/输入/按钮均无 bounds，替换文本经实体直接设入也不影响折叠态快捷键。
    assert!(
        cx.debug_bounds("find-replace-row").is_none()
            && cx.debug_bounds("find-replace-input-wrap").is_none()
            && cx.debug_bounds("find-replace-btn").is_none()
            && cx.debug_bounds("find-replace-all-btn").is_none(),
        "折叠态替换行全部无 bounds"
    );
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    // 输入框持焦：Ctrl+Shift+H 冒泡到编辑区 on_key_down → 全部替换。
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "b b b", "Ctrl+Shift+H 应全部替换");

    // 关条后 Ctrl+Shift+H → no-op（不误伤）。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    settle(cx);
    assert_eq!(
        editor_text(&host, cx),
        "b b b",
        "关条后 Ctrl+Shift+H 不得误伤当前文档"
    );
    let _ = input;
}

/// 判别式·全部替换「匹配间原文保留」（最高风险单笔重建）：原文含匹配间非匹配内容
/// （" bb "、" cc "），全部替换后必须**精确字节相等** 「xx bb xx cc xx」。撤掉
/// 「匹配间原文保留」（把 [first..last) 直接整段替换成 repl 重复 N 次 → 丢弃中间
/// 内容）→ 期望串不匹配 → 红。既有 `find_replace_empty_string_deletes_matches` 只断言
/// `!contains("aa")`，对「丢内容」无判别力，本条补上。
#[gpui::test]
fn find_replace_all_preserves_between_match_content(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa cc aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "xx");
    click_element(cx, "find-replace-all-btn");
    let ed = ed_of(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()),
        "xx bb xx cc xx",
        "全部替换须保留匹配间原文（\"aa bb aa cc aa\" → \"xx bb xx cc xx\"）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        0,
        "替换全部后匹配归 0"
    );
    // 一次 undo 全恢复（含匹配间内容的整批 = 单撤销单元）。
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(
        editor_text(&host, cx),
        "aa bb aa cc aa",
        "一次 undo 恢复原文"
    );
    let _ = input;
}

/// 判别式·全部替换走「当前开关」而非引擎默认：正则开 → 按正则命中替换（"a.c" 视为
/// 正则命中 3 处 "abc"）。撤掉 find_replace_all 的正则接线（恒按字面量传给
/// compute_matches_with）→ "a.c" 字面不命中 → 文本不变 → 红。
#[gpui::test]
fn find_replace_all_honors_regex_toggle(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc abc abc");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "a.c", &input);
    // 切正则：字面 "a.c" 不命中（0 匹配），切正则后命中 3。
    let ed0 = ed_of(&host, cx);
    cx.update(|_, cx| ed0.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    type_replace(&host, cx, "x");
    click_element(cx, "find-replace-all-btn");
    let ed = ed_of(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()),
        "x x x",
        "正则开 → 全部替换按正则命中（\"abc abc abc\" → \"x x x\"）"
    );
    let _ = input;
}

/// 判别式·替换后残留防抖被 `scan_epoch` 推进丢弃：`insert_edit` 内部 `find_edit_invalidate`
/// 会排一单 200ms Inspect 防抖重扫。替换**非首个**匹配（anchor 后落下一匹配 5..7）后，
/// 推进时钟让防抖到期 → current/selection/status 必须保持 5..7（不回退首个 0..2）。
/// 撤掉起扫前的 `scan_epoch` 推进 → 防抖到期旧代号路径重算/落地 → current 被拉回 → 红。
#[gpui::test]
fn find_replace_debounce_does_not_re_drag_current(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    let ed = ed_of(&host, cx);
    // 导航到第二个匹配（3..5）再替换：替换后文本 "aa b aa"（7B），剩 [0..2, 5..7]，
    // nextMatch（start>=3）→ 5..7；selection/current 均落 5..7、status 2/2。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(3..5),
        "导航后当前 = 第二个匹配 3..5"
    );
    click_element(cx, "find-replace-btn");
    let (n_before, cur_before, sel_before, status_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(n_before, 2, "替换一处后剩 2 个匹配");
    assert_eq!(
        cur_before,
        Some(5..7),
        "替换 3..5 后当前应停在下一匹配 5..7"
    );
    assert_eq!(sel_before, 5..7, "selection = 下一完整匹配 5..7");
    assert_eq!(status_before, "2/2", "status 为文档序绝对序号 2/2");
    // 推进时钟 250ms > 200ms 防抖 → insert_edit 排的残留重扫到期。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    settle(cx);
    let (n, cur_after, sel_after, status_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().2,
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(n, 2, "匹配数不变");
    assert_eq!(
        cur_after,
        Some(5..7),
        "防抖到期不得把 current 拉回首个（cur_after={cur_after:?} n={n}）"
    );
    assert_eq!(sel_after, 5..7, "防抖到期后 selection 仍为整匹配 5..7");
    assert_eq!(status_after, "2/2", "防抖到期后 status 仍 2/2");
    let _ = input;
}

/// 判别式·替换最后一处后按 VSCode `replace()` 语义 loop 回绕首匹配（完整/settled 无候选
/// → wrap 首匹配并整匹配选中；不是收拢为 None）：导航到最后一处匹配并替换 → 文本
/// "aa aa b"，匹配表 [0..2, 3..5]，同一 state 的 rescan 后 MoveAfter 锚回绕到 0..2。
/// 撤掉回绕/把锚写成 selection.start 之外或残留 focus_first=None → current/selection
/// 非 Some(0..2)/status 非 1/2 → 红。且 undo 仍一次恢复原文。
#[gpui::test]
fn find_replace_last_current_wraps_to_first(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    let ed = ed_of(&host, cx);
    // 导航到最后一处匹配（6..8）：输入后 current=首个，find_next ×2。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(6..8),
        "导航后当前 = 最后一处匹配 6..8"
    );
    // 替换最后一处 → 文本 "aa aa b"，匹配表 [0..2, 3..5]；替换尾锚在其后无候选 → 回绕首匹配。
    click_element(cx, "find-replace-btn");
    let (text, cur, sel, n, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_state().2,
            e.test_find_status(),
        )
    });
    assert_eq!(text, "aa aa b", "单处替换最后一处");
    assert_eq!(n, 2, "剩余两处残留匹配");
    assert_eq!(
        cur,
        Some(0..2),
        "末匹配替换后 VSCode loop 回绕首匹配（current=Some(0..2)）"
    );
    assert_eq!(sel, 0..2, "回绕目标整匹配选中（selection=0..2）");
    assert_eq!(status, "1/2", "回绕后 status 为文档序 1/2");
    // undo 仍一次恢复原文。
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "aa aa aa", "一次 undo 恢复原文");
    let _ = input;
}

/// 判别式·正则派生零长匹配（`a*`）不得在替换全部时插入：引擎 `compute_matches_with`
/// 跳过 `m.start()==m.end()` 的零宽命中 → 对 "bbb" 查询 `a*` 切正则后 0 匹配、全部替换
/// no-op、文本保持 "bbb"。撤掉引擎零长跳过 → `a*` 在字间产生零长匹配、全部替换在每个
/// 边界插入替换串 → 文本被改写 → 红。同时验证零长被过滤后高亮计数也为 0（不可见项不占额）。
#[gpui::test]
fn find_replace_all_regex_zero_length_no_insert(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "bbb");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "a*", &input);
    let ed = ed_of(&host, cx);
    // 切正则 → 重扫：零长匹配被引擎过滤 → 0 匹配（"bbb" 无 a）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    let (n, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_status())
    });
    assert_eq!(
        (n, status),
        (0, "无匹配".to_string()),
        "正则 a* 对 bbb 零长被过滤 → 0 匹配"
    );
    // 全部替换 target → no-op（0 匹配）→ 文本保持 "bbb"（不插入）。
    type_replace(&host, cx, "z");
    click_element(cx, "find-replace-all-btn");
    let after = cx.update(|_, cx| ed.read(cx).text_string());
    assert!(
        after == "bbb",
        "零长匹配不可替换插入（after={after:?}）；撤掉引擎零长跳过 → 全替换在边界插 z → 红"
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// F2：单处/全部替换对齐 VSCode（不跳顶、前进/保持选区与视口）
// ---------------------------------------------------------------------------

/// 判别式·单处替换「selection 范围 ≠ nextMatch 只选中不替换」（VSCode replace()）：
/// 非匹配/部分选区点击替换 → 文本不变、只静默选中 nextMatch、start_position=原选区 head；
/// 再点（selection==nextMatch）才替换并前进到锚后匹配。撤掉 selection==nextMatch 条件 →
/// 首点直接改文本 → 红。
#[gpui::test]
fn find_replace_current_selection_mismatch_only_selects(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo bar foo bar foo");
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "foo", &input);
    type_replace(&host, cx, "X");
    let ed = ed_of(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_matches()),
        vec![0..3, 8..11, 16..19],
        "三处 foo 匹配"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        0..3,
        "前置：输入落地选中首个完整匹配"
    );
    // 非匹配选区（4..5 = "b"）：nextMatch = 首个 start>=4 → 8..11。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(4..5, ecx));
    });
    settle(cx);
    click_element(cx, "find-replace-btn");
    let (text1, sel1, cur1, status1, start1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.selection().range(),
            e.test_find_current_range(),
            e.test_find_status(),
            e.test_find_start_position(),
        )
    });
    assert_eq!(text1, "foo bar foo bar foo", "非匹配选区：不改文本");
    assert_eq!(sel1, 8..11, "只静默选中 nextMatch（8..11 整匹配）");
    assert_eq!(cur1, Some(8..11), "current 同步落到 nextMatch");
    assert_eq!(status1, "2/3", "status 为文档序绝对序号 2/3");
    assert_eq!(
        start1,
        Some(5),
        "start_position 更新为原选区 head（VSCode line 501）"
    );
    // 部分选区（8..10，截断在匹配内）：nextMatch = 8..11，范围不等 → 仍只选中。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(8..10, ecx));
    });
    settle(cx);
    click_element(cx, "find-replace-btn");
    let (text2, sel2, start2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.selection().range(),
            e.test_find_start_position(),
        )
    });
    assert_eq!(text2, "foo bar foo bar foo", "部分选区：不改文本");
    assert_eq!(sel2, 8..11, "只静默选中完整 nextMatch 8..11");
    assert_eq!(start2, Some(10), "start_position = 原选区 head=10");
    // 再点一次：selection（8..11）== nextMatch → 替换并推进到锚（8+1=9）后匹配 14..17。
    click_element(cx, "find-replace-btn");
    let (text3, sel3, cur3, n3, status3) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.selection().range(),
            e.test_find_current_range(),
            e.test_find_state().2,
            e.test_find_status(),
        )
    });
    assert_eq!(text3, "foo bar X bar foo", "第二次点击才替换该匹配");
    assert_eq!(n3, 2, "剩余 2 个匹配");
    assert_eq!(cur3, Some(14..17), "推进到替换尾锚之后的下一匹配");
    assert_eq!(sel3, 14..17, "selection = 下一完整匹配 14..17");
    assert_eq!(status3, "2/2", "status 为文档序 2/2");
    let _ = input;
}

/// 判别式·中部长文档单处替换：可见匹配替换后前进到锚（替换尾）后匹配、整匹配选中、
/// status 绝对序号、视口不动（无跳顶）。撤掉锚/恢复视口/旧 focus_first → 选区或视口红。
#[gpui::test]
fn find_replace_current_mid_doc_advances_without_top_jump(cx: &mut TestAppContext) {
    let rows = 1000usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 10 == 0 {
                format!("line {i} update value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(501, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(495);
        });
    });
    settle(cx);
    let (scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_text_scroll_top(), e.viewport_top_line())
    });
    assert!(top_before > 100, "前置：视口在中部（top={top_before}）");
    let input = open_replace(&host, cx);
    type_query(&host, cx, "update", &input);
    let (old_matches, old_cur, old_sel, old_status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(old_matches.len(), 100, "1000 行每 10 行一处 update");
    assert_eq!(
        old_cur,
        Some(old_matches[51].clone()),
        "当前 = 锚后行 510（idx 51）"
    );
    assert_eq!(old_sel, old_matches[51], "selection 为完整匹配");
    assert_eq!(old_status, "52/100");
    type_replace(&host, cx, "changed");
    click_element(cx, "find-replace-btn");
    let (after_text, matches, cur, sel, status, scroll_after, top_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
            e.test_text_scroll_top(),
            e.viewport_top_line(),
        )
    });
    let old_range = old_matches[51].clone();
    let mut expected_text = text.clone();
    expected_text.replace_range(old_range.clone(), "changed");
    assert_eq!(after_text, expected_text, "只替换当前匹配一处");
    assert_eq!(matches.len(), 99, "替换后剩 99 处匹配");
    let old_next = old_matches[52].clone();
    let delta = "changed".len() as isize - old_range.len() as isize;
    let expected_next = (old_next.start as isize + delta) as usize
        ..(old_next.end as isize + delta) as usize;
    assert_eq!(
        cur,
        Some(expected_next.clone()),
        "current = 锚后下一匹配（原行 520 位移 {delta}）"
    );
    assert_eq!(sel, expected_next, "selection = 锚后完整匹配");
    let idx = matches
        .iter()
        .position(|m| *m == expected_next)
        .expect("新匹配表应含锚后匹配");
    assert_eq!(
        status,
        format!("{}/{}", idx + 1, matches.len()),
        "status 为文档序绝对序号"
    );
    assert_eq!(scroll_after, scroll_before, "目标在视口内 → 视口不滚动");
    assert_eq!(top_after, top_before, "视口顶不变（无跳顶）");
    let _ = input;
}

/// 判别式·大档（>FIND_ASYNC_MAX_LINES）单处替换：替换后不读旧 matches、不跳顶；
/// 异步阶段 A 无锚后候选挂 pending，阶段 B 完整落地后 MoveAfter 前进到锚后匹配。
/// 撤掉 MoveAfter/旧 matches 残留 → current/selection/status/视口红。
#[gpui::test]
fn find_replace_current_big_doc_no_stale_jump(cx: &mut TestAppContext) {
    let rows = 100_010usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "100,010 行必须超过大档异步门限"
    );
    let text = big_doc_text(rows, 10);
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(50_003, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(50_000);
        });
    });
    settle(cx);
    let (scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_text_scroll_top(), e.viewport_top_line())
    });
    assert!(top_before > 1000, "前置：视口在中部（top={top_before}）");
    let input = open_replace(&host, cx);
    type_query(&host, cx, "test", &input);
    assert!(
        tick_until_status(cx, &ed, "5002/10001", 6000),
        "大档异步扫应落地并锚到行 50_010（当前 status={}）",
        cx.update(|_, cx| ed.read(cx).test_find_status())
    );
    let next_line_start = cx.update(|_, cx| ed.read(cx).offset_for_line_col(50_010, 5));
    let (cur_before, sel_before, matches_before, total_before, scroll_mid, top_mid) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_find_current_range(),
                e.selection().range(),
                e.test_find_matches(),
                e.test_find_total(),
                e.test_text_scroll_top(),
                e.viewport_top_line(),
            )
        });
    assert_eq!(matches_before.len(), 10001, "100,010 行每 10 行一处 test");
    assert_eq!(total_before, Some(10001));
    assert_eq!(
        cur_before,
        Some(next_line_start..next_line_start + 4),
        "首次异步落地 current = 锚后匹配行 50_010"
    );
    assert_eq!(
        sel_before,
        next_line_start..next_line_start + 4,
        "着陆选中完整匹配"
    );
    assert_eq!(scroll_mid, scroll_before, "目标在视口内 → 首次扫不滚动");
    assert_eq!(top_mid, top_before);
    type_replace(&host, cx, "Z");
    click_element(cx, "find-replace-btn");
    assert!(
        tick_until_status(cx, &ed, "5002/10000", 8000),
        "大档单替后异步重扫应落地并前进到锚后匹配（当前 status={}）",
        cx.update(|_, cx| ed.read(cx).test_find_status())
    );
    let (after_text, matches, cur, sel, status, scroll_after, top_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
            e.test_text_scroll_top(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(
        after_text.len(),
        text.len() - 3,
        "只替换一处 test(4B)→Z(1B)"
    );
    assert_eq!(
        after_text.lines().nth(50_010),
        Some("xxxx Z"),
        "行 50_010 已替换且无其它行变化"
    );
    assert_eq!(matches.len(), 10000, "替换后剩 10000 处匹配");
    let expected_next_start = cx.update(|_, cx| ed.read(cx).offset_for_line_col(50_020, 5));
    assert_eq!(
        cur,
        Some(expected_next_start..expected_next_start + 4),
        "current 前进到锚后下一匹配行 50_020"
    );
    assert_eq!(
        sel,
        expected_next_start..expected_next_start + 4,
        "selection = 锚后完整匹配（非旧匹配/非塌缩）"
    );
    assert_eq!(status, "5002/10000", "status 为文档序绝对序号（无跳首）");
    assert_eq!(scroll_after, scroll_before, "目标在视口内 → 视口不滚动");
    assert_eq!(top_after, top_before, "视口顶不变（不跳顶）");
    let _ = input;
}

/// 判别式·小档全部替换保持映射后的选区（方向保持）+ 原视口 + Inspect 重算：
/// 中/顶部均有匹配，选区反选+滚动中部 → ReplaceAll 后文本逐字正确、选区按替换映射、
/// 视口不变、current=None。撤掉选区/视口恢复或 reveal 顶部/末 → 红。
#[gpui::test]
fn find_replace_all_preserves_selection_viewport_small(cx: &mut TestAppContext) {
    let rows = 600usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 10 == 0 {
                format!("line {i} foo tail {i}")
            } else {
                format!("line {i} plain text {i}")
            }
        })
        .collect();
    let text = lines.join("\n");
    let expected = text.replace("foo", "QUUX");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "foo", &input);
    type_replace(&host, cx, "QUUX");
    // 行 310 = "line 310 foo tail 310"；foo 在列 9..12；反选 5..15（anchor=15, head=5）。
    let head_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(310, 5));
    let anchor_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(310, 15));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.restore_view_and_selection(Some(300), anchor_off, head_off);
        });
    });
    settle(cx);
    let (sel_before, scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.selection(),
            e.test_text_scroll_top(),
            e.viewport_top_line(),
        )
    });
    assert!(sel_before.reversed(), "前置：反向选区（anchor=15 > head=5）");
    assert_eq!(sel_before.anchor, anchor_off);
    assert_eq!(sel_before.head, head_off);
    assert_eq!(top_before, 300, "前置：视口在中部行 300");
    // 行 310 前 31 处 foo（行 0..300 每 10 行）+ 行 310 自身 1 处各 +1B：
    // head（在匹配前）+31，anchor（在匹配后）+32。
    let expect_head = head_off + 31;
    let expect_anchor = anchor_off + 32;
    click_element(cx, "find-replace-all-btn");
    let (after_text, matches, cur, status, sel_after, scroll_after, top_after) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.text_string(),
                e.test_find_matches(),
                e.test_find_current_range(),
                e.test_find_status(),
                e.selection(),
                e.test_text_scroll_top(),
                e.viewport_top_line(),
            )
        });
    assert_eq!(after_text, expected, "全部替换文本逐字正确");
    assert_eq!(matches.len(), 0, "替换后无残留 foo 匹配");
    assert_eq!(cur, None, "Inspect 重算：无残留 current=None");
    assert_eq!(status, "无匹配");
    assert_eq!(
        sel_after,
        Selection::from_range(expect_anchor, expect_head),
        "映射后的反向选区保持（anchor +32 / head +31，方向不变）"
    );
    assert!(sel_after.reversed(), "选区方向保持 reverse");
    assert_eq!(scroll_after, scroll_before, "视口 px 不变（不跳顶/不跳末）");
    assert_eq!(top_after, top_before, "视口顶行不变（top=300）");
    let _ = input;
}

/// 判别式·大档后台全部替换（>REPLACE_ALL_ASYNC_MIN_LINES）：
/// - 选区/视口必须在 commit 时（swap 前）捕获：派发后、后台期间用户移动选区/滚动
///   （行 10_000 → 行 15_000 / top 9990 → 14990），commit 后须保持「移动后」映射态；
/// - 不 `selection.place(head)` / 不 reveal_caret：视口顶保持 14990、方向保持、无跳顶；
/// - 重扫 Inspect：匹配清除、current=None。撤 commit 捕获/映射/视口恢复任一 → 红。
#[gpui::test]
fn find_replace_all_preserves_viewport_big_doc(cx: &mut TestAppContext) {
    let rows = 20_005usize;
    assert!(
        rows > config::limits::REPLACE_ALL_ASYNC_MIN_LINES,
        "20,005 行必须走大档后台 replace-all（阈值 20k）"
    );
    let text = replace_probe_doc(rows);
    let expected = text.replace("line", "row");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "line", &input);
    assert!(
        tick_until_status(cx, &ed, "1/20005", 4000),
        "前置：20,005 行 query line 落精确 total（当前 status={}）",
        cx.update(|_, cx| ed.read(cx).test_find_status())
    );
    type_replace(&host, cx, "row");
    // 派发时选区/视口（若实现错误地在派发时捕获，会保留这份 → 红）。
    let old_anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(10_000, 12));
    let old_head = cx.update(|_, cx| ed.read(cx).offset_for_line_col(10_000, 6));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.restore_view_and_selection(Some(9_990), old_anchor, old_head);
        });
    });
    settle(cx);
    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    // 后台期间移动选区/视口到另一位置：commit 必须捕获「此刻」这一份。
    let anchor_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15_000, 12));
    let head_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15_000, 6));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.restore_view_and_selection(Some(14_990), anchor_off, head_off);
        });
    });
    settle(cx);
    let (scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_text_scroll_top(), e.viewport_top_line())
    });
    assert!(top_before > 1000, "前置：视口在中部（top={top_before}）");
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("大档全部替换后台提交超时");
        }
    }
    settle(cx);
    let (after_text, matches, cur, status, sel_after, scroll_after, top_after) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.text_string(),
                e.test_find_matches(),
                e.test_find_current_range(),
                e.test_find_status(),
                e.selection(),
                e.test_text_scroll_top(),
                e.viewport_top_line(),
            )
        });
    assert_eq!(after_text, expected, "后台全部替换文本逐字正确");
    assert_eq!(matches.len(), 0, "替换后 line→row 无残留匹配");
    assert_eq!(cur, None, "重扫 Inspect：current=None");
    assert_eq!(status, "无匹配");
    // 行 15_000 前 15,000 处 + 行 15_000 自身 1 处各 -1B → 两端均 -15,001。
    let expect_anchor = anchor_off - 15_001;
    let expect_head = head_off - 15_001;
    assert_eq!(
        sel_after,
        Selection::from_range(expect_anchor, expect_head),
        "commit 时映射的选区保持（取后台期间移动到 15_000 行的选区）"
    );
    assert!(sel_after.reversed(), "选区方向保持 reverse");
    assert_eq!(scroll_after, scroll_before, "视口 px 保持（不跳顶）");
    assert_eq!(top_after, top_before, "视口顶行保持（top=14990）");
    assert!(top_after > 1000, "未跳回顶部");
    let _ = input;
}

/// P1 判别式·单处替换跨折叠展开 + wrap：视口顶是逻辑行/段/偏移内容锚，替换命中
/// 视口上方折叠隐藏体 → insert_edit 自动展开折叠 + wrap 段表按新可视行重建；旧 px
/// 会把视口顶从 400 带到 341（折叠隐藏 59 行折算的旧视觉行），新锚经替换映射 + 新表
/// 回到 400。判别红：恢复旧 `scroll_top_px`/`scroll_to_px(saved)` → top_after=341 → 红。
#[gpui::test]
fn find_replace_current_wrap_fold_expand_preserves_top_anchor(cx: &mut TestAppContext) {
    let rows = 600usize;
    let tail = "word ".repeat(60);
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i == 130 {
                format!("line{i} needle {tail}")
            } else {
                format!("line{i} {tail}")
            }
        })
        .collect();
    let text = lines.join("\n");
    let expected = text.replace("needle", "ZZZZ");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    toggle_wrap_on(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_set_fold(100, 160)));
    settle(cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "needle", &input);
    let match_range = cx
        .update(|_, cx| ed.read(cx).test_find_current_range())
        .expect("前置：唯一 needle 命中");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        match_range,
        "前置：selection 为完整匹配（位于折叠隐藏体行 130）"
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.scroll_to_line(400)));
    settle(cx);
    let (top_before, vis_before, wrap_total, folds_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.viewport_top_line(),
            e.test_folds().visual_line_count(),
            e.test_wrap_total_rows(),
            e.test_folds().folds().to_vec(),
        )
    });
    assert_eq!(top_before, 400, "前置：视口顶逻辑行 400");
    assert_eq!(folds_before.len(), 1, "前置：折叠 [100,160)");
    assert_eq!(vis_before, rows - 59, "前置：折叠隐藏 59 行");
    assert!(
        wrap_total > vis_before,
        "前置：长行真折行（段总数 {wrap_total} > 可视行 {vis_before}）"
    );

    type_replace(&host, cx, "ZZZZ");
    click_element(cx, "find-replace-btn");
    let (after_text, matches, top_after, folds_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.text_string(),
            e.test_find_matches(),
            e.viewport_top_line(),
            e.test_folds().folds().to_vec(),
        )
    });
    assert_eq!(after_text, expected, "单处替换文本正确（只改 line 130）");
    assert_eq!(matches.len(), 0, "替换后无残留 needle 匹配");
    assert!(folds_after.is_empty(), "命中折叠隐藏体 → 折叠自动展开（判别前提）");
    assert_eq!(
        top_after, top_before,
        "替换后视口顶保持逻辑行 400（旧 px 恢复会落在 341 → 红）"
    );
    let _ = input;
}

/// P1 判别式·小档全部替换跨折叠展开 + wrap：替换前捕获视口顶内容锚，替换后按新
/// fold/wrap 表恢复；旧 px 在折叠展开 + 段表重建后指向折叠前视觉行对应的逻辑行 341。
/// 判别红：恢复旧 `scroll_top_px`/`scroll_to_px(saved)` → top_after=341 ≠ 400 → 红。
#[gpui::test]
fn find_replace_all_small_wrap_fold_expand_preserves_top_anchor(cx: &mut TestAppContext) {
    let rows = 600usize;
    let tail = "word ".repeat(60);
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i == 0 || i == 400 {
                format!("line{i} test {tail}")
            } else {
                format!("line{i} {tail}")
            }
        })
        .collect();
    let text = lines.join("\n");
    let expected = text.replace("test", "ZZZZ");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    toggle_wrap_on(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_set_fold(100, 160)));
    settle(cx);
    let input = open_replace(&host, cx);
    type_query(&host, cx, "test", &input);
    let head_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(400, 15));
    let anchor_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(400, 22));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.restore_view_and_selection(Some(400), anchor_off, head_off);
        });
    });
    settle(cx);
    let (top_before, vis_before, wrap_total, folds_before, sel_before) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.viewport_top_line(),
                e.test_folds().visual_line_count(),
                e.test_wrap_total_rows(),
                e.test_folds().folds().to_vec(),
                e.selection(),
            )
        });
    assert_eq!(top_before, 400, "前置：视口顶逻辑行 400");
    assert_eq!(folds_before.len(), 1, "前置：折叠 [100,160)");
    assert_eq!(vis_before, rows - 59, "前置：折叠隐藏 59 行");
    assert!(
        wrap_total > vis_before,
        "前置：长行真折行（段总数 {wrap_total} > 可视行 {vis_before}）"
    );

    type_replace(&host, cx, "ZZZZ");
    click_element(cx, "find-replace-all-btn");
    let (after_text, matches, top_after, folds_after, sel_after) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.text_string(),
                e.test_find_matches(),
                e.viewport_top_line(),
                e.test_folds().folds().to_vec(),
                e.selection(),
            )
        });
    assert_eq!(after_text, expected, "小档全部替换文本正确");
    assert_eq!(matches.len(), 0, "替换后无残留 test 匹配");
    assert!(folds_after.is_empty(), "跨折叠替换包络 → 折叠自动展开（判别前提）");
    assert_eq!(sel_after, sel_before, "同长度替换映射选区保持");
    assert_eq!(
        top_after, top_before,
        "替换后视口顶保持逻辑行 400（旧 px 恢复会落在 341 → 红）"
    );
    let _ = input;
}

/// P1 判别式·大档后台全部替换（>20k 行 → FastIdentity 段表重置为 1 段/行）+ wrap +
/// 折叠展开：提交前捕获视口顶内容锚、swap 的 fold/wrap 同步后按新表恢复；旧 px 在
/// 旧段表（~2 段/行 + 折叠隐藏）下约 29802 段，新恒等表总量 20001 段 → 夹到底。
/// 判别红：恢复旧 `scroll_top_px`/`scroll_to_px(saved)` → top_after≈19960 ≠ 15000 → 红。
#[gpui::test]
fn find_replace_all_big_wrap_fold_expand_preserves_top_anchor(cx: &mut TestAppContext) {
    let rows = 20_001usize;
    assert!(
        rows > config::limits::REPLACE_ALL_ASYNC_MIN_LINES,
        "20,001 行必须走大档后台 replace-all（阈值 20k）"
    );
    let tail = "word ".repeat(60);
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i == 0 || i == 15_000 {
                format!("line{i} test {tail}")
            } else {
                format!("line{i} {tail}")
            }
        })
        .collect();
    let text = lines.join("\n");
    let expected = text.replace("test", "ZZZZ");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    toggle_wrap_on(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_set_fold(100, 200)));
    settle(cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    let head_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15_000, 15));
    let anchor_off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15_000, 22));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.restore_view_and_selection(Some(15_000), anchor_off, head_off);
        });
    });
    settle(cx);
    let (top_before, vis_before, wrap_total, folds_before, sel_before) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.viewport_top_line(),
                e.test_folds().visual_line_count(),
                e.test_wrap_total_rows(),
                e.test_folds().folds().to_vec(),
                e.selection(),
            )
        });
    assert_eq!(top_before, 15_000, "前置：视口顶逻辑行 15,000");
    assert_eq!(folds_before.len(), 1, "前置：折叠 [100,200)");
    assert_eq!(vis_before, rows - 99, "前置：折叠隐藏 99 行");
    assert!(
        wrap_total > vis_before,
        "前置：长行真折行（段总数 {wrap_total} > 可视行 {vis_before}）"
    );

    type_replace(&host, cx, "ZZZZ");
    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        pumps += 1;
        if pumps > 6000 {
            panic!("大档全部替换后台提交超时");
        }
    }
    settle(cx);
    let (after_text, matches, top_after, folds_after, sel_after) =
        cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.text_string(),
                e.test_find_matches(),
                e.viewport_top_line(),
                e.test_folds().folds().to_vec(),
                e.selection(),
            )
        });
    assert_eq!(after_text, expected, "后台全部替换文本正确");
    assert_eq!(matches.len(), 0, "替换后无残留 test 匹配");
    assert!(folds_after.is_empty(), "跨折叠替换包络 → 折叠自动展开（判别前提）");
    assert_eq!(sel_after, sel_before, "同长度替换映射选区保持（方向不变）");
    assert_eq!(
        top_after, 15_000,
        "替换后视口顶保持逻辑行 15,000（旧 px 恢复在恒等段表下夹到底 → 红）"
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// 概览标尺（长文档阅读导航，2026-12-04）
// ---------------------------------------------------------------------------

/// 概览标尺（VSCode 同款：画在竖向滚动条**轨道内**、拇指之下，不再有独立左侧细竖带）：
/// find 有匹配 → 喂给竖向滚动条 `track_markers` 的标尺标记（t = 轨道内纵向占比 0..1，
/// 按「文档行 / 内容总行数」等比映射），当前命中 accent、其余 fg_muted；无匹配 / 关条 →
/// 无标记。（判别式：撤掉「仅 find 激活才产」或「t 等比映射」任一 → 红。）
#[gpui::test]
fn overview_ruler_marks_find_hits(cx: &mut TestAppContext) {
    // 22 行；行 {7,14,21} 含 "needle"。
    let mut lines: Vec<String> = (0..=21).map(|i| format!("line{i}")).collect();
    lines[7].push_str(" needle");
    lines[14].push_str(" needle");
    lines[21].push_str(" needle");
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);

    let ed = ed_of(&host, cx);

    // 未开 find → 无标尺标记。
    let empty: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(empty, Vec::new(), "未开 find 不应有标尺标记");

    let input = open_find(&host, cx);
    // 开了但无匹配 → 仍无标记。
    let empty: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(empty, Vec::new(), "find 无匹配不应有标尺标记");
    type_query(&host, cx, "needle", &input);

    // 内容总行数口径 = `scroll_item_count`（与竖向滚动条 content_height 同行同量程）→
    // t = 文档行 / 内容总行数（行高分子分母约去，与窗口/行高无关，无比例漂移）。
    let total = cx.update(|_, cx| ed.read(cx).test_scroll_item_count()) as f32;
    assert!(total > 21., "22 行文档内容总行数应 > 21（含底部预留）");
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(markers.len(), 3, "3 个命中行 → 3 枚标记（同行去重）");
    let expect_t: Vec<f32> = [7usize, 14, 21].iter().map(|&l| l as f32 / total).collect();
    for (got, exp) in markers.iter().zip(&expect_t) {
        assert!(
            (got.t - exp).abs() < 1e-6,
            "标记 t 应按「文档行/内容总行数」等比映射（{} vs {exp}）",
            got.t
        );
        assert!(
            got.t >= 0. && got.t <= 1.,
            "标记 t 必须落在轨道占比 0..1（{}）",
            got.t
        );
    }
    // 首命中（行 7）为当前 → accent；其余 → fg_muted（查主题语义色，禁裸色）。
    let (accent, muted) = cx.update(|_, cx| {
        let c = ui::theme::Theme::global(cx).colors;
        (c.accent.into(), c.fg_muted.into())
    });
    let (accent, muted): (Hsla, Hsla) = (accent, muted);
    assert_eq!(markers[0].color, accent, "首命中标尺标记应为 accent");
    for m in &markers[1..] {
        assert_eq!(m.color, muted, "其余标尺标记应为 fg_muted");
    }

    // 渲染层：竖向滚动条轨道在（标尺在轨道内）；旧独立细竖带 `ce-overview-ruler` 已删除。
    assert!(
        cx.debug_bounds("ce-vscrollbar-overlay").is_some(),
        "竖向滚动条轨道应渲染（标尺画在轨道内）"
    );
    assert!(
        cx.debug_bounds("ce-overview-ruler").is_none(),
        "旧独立标尺细竖带已删除（并入轨道，不再有滚动条左侧独立竖带）"
    );

    // 关条（Esc）→ 标记清空（判别式：撤掉 close 清 matches/visible → 此断言红）。
    cx.update(|window, cx| ed.update(cx, |e, ecx| e.close_find(window, ecx)));
    settle(cx);
    let after_close: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(after_close, Vec::new(), "关条后标尺标记应清空");
    let _ = input;
}

/// 概览标尺**运行时开关**判别式（撤 `self.overview_ruler` 检查或撤 `set_overview_ruler`
/// → 红）：默认种子 = 开（既有 `overview_ruler_marks_find_hits` 仍绿）；运行时
/// `set_overview_ruler(false)` → 同一命中态下标记为空 Vec；再 `set_overview_ruler(true)`
/// → 恢复非空。等价于查看菜单「概览标尺」开关切到编辑器后的渲染效果。
#[gpui::test]
fn overview_ruler_off_clears_marks_and_back(cx: &mut TestAppContext) {
    // 22 行；行 {7,14,21} 含 "needle"。
    let mut lines: Vec<String> = (0..=21).map(|i| format!("line{i}")).collect();
    lines[7].push_str(" needle");
    lines[14].push_str(" needle");
    lines[21].push_str(" needle");
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);

    let ed = ed_of(&host, cx);

    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);

    // 默认种子 = 开：命中态下标记非空。
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert!(!markers.is_empty(), "默认概览标尺应开启 → 命中标记非空");
    // 运行时关闭 → 同一命中态下清空（判别式：撤 `self.overview_ruler` 检查或撤 setter → 红）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_overview_ruler(false)));
    let empty: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(empty, Vec::new(), "set_overview_ruler(false) → 命中标记清空");
    // 再开 → 恢复非空（判别式：setter 无效果 = 开不回 → 红）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_overview_ruler(true)));
    let back: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(back.len(), 3, "set_overview_ruler(true) → 3 个命中标记恢复");
    let _ = input;
}

// ---------------------------------------------------------------------------
// 大档后台化 + 全文桶密度标尺（2026-12-05；需求：查词不卡死 + 高频词标尺覆盖全档）
//
// 判别式（撤实现=红）：
// - F1：大档查稀有词 find 调用「同步返回 < 5ms」（撤后台化改回主线程同步全档扫 = 红）
// - F2：先「test」（慢）立即改「test2」，最终只落地 test2（撤代际合并丢旧 = 红）
// - F3：高频词 cap 触发，标尺密度标记 t_max ≥ 0.9 覆盖全档（撤桶回退 individual 聚顶 = 红）
// - F4：小档仍走同步路径、无 total/buckets、individual marker 路径保留（既有测试全绿）
// ---------------------------------------------------------------------------

/// 构造 `rows` 行测试大档（每行 ~5–9B，`test` 每 `every` 行出现一次 → 高频词命中超
/// [`crate::editor::find::FIND_MATCH_CAP`]（200）触发 cap）。
fn big_doc_text(rows: usize, every: usize) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % every == 0 {
            lines.push("xxxx test".to_string());
        } else {
            lines.push("xxxx".to_string());
        }
    }
    lines.join("\n")
}

/// F1：大档查词不阻塞主线程（同步返回 < 100ms）+ 后台完成后结果落地。
#[gpui::test]
fn find_big_doc_async_no_block_and_lands(cx: &mut TestAppContext) {
    use std::time::Instant;
    let rows = 400_000usize; // 远超 FIND_ASYNC_MAX_LINES(100k)；同档同步全扫 ~5.5s，阈值 100ms 余量足
    // 随机抽样行布满 "test"（~10 万命中，cap 触发）→ 大档命中超上限路径真实。
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % 4 == 0 {
            lines.push("xxxx test".to_string());
        } else {
            lines.push("xxxx".to_string());
        }
    }
    // 追加 3 处稀疏 "needle" 命中（首/中/尾）→ 断言后台全扫产物（matches/total/buckets）。
    lines[3].push_str(" needle");
    lines[rows / 2].push_str(" needle");
    lines[rows - 1].push_str(" needle");
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("needle", window, scx));
    });
    settle(cx);

    // 同步走「重扫落地」入口（大档 → 后台路径）：调用返回 < 5ms = 主线程未同步全档扫。
    // 判别式：撤销后台化（find 改回主线程同步 compute）→ 本断言红（百 ms 级阻塞）。
    let t0 = Instant::now();
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    let call_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // 判别式：撤销后台化（find 改回主线程同步 compute_matches_with 全档扫）→ 本断言红。
    // 实测基线：大档后台调用的主线程成本 ~15ms（测试夹具 spawn/update 开销）；同档
    // 同步全档扫 = ~11,000ms（~11s，主线程阻塞即「卡死」源）。取 100ms 阈值 = 100× 余量，
    // 稳健区分「未扫」（~15ms）与「同步全扫」（~11s）。
    assert!(
        call_ms < 100.0,
        "大档查词 find 调用主线程阻塞 {call_ms:.1}ms ≥ 100ms（应后台化；同步全扫 ~11s）"
    );

    // 泵后台完成 → 结果落地（matches / total / buckets 到位）。
    cx.run_until_parked();
    cx.run_until_parked();
    let (_, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, "needle");
    assert!(vis);
    assert_eq!(n, 3, "3 处稀疏命中全部落地（后台全扫不早停）");
    assert_eq!(cur, Some(0));
    let total = cx.update(|_, cx| ed.read(cx).test_find_total());
    assert_eq!(total, Some(3), "大档后台全扫 → 精确总数");
    let (buckets, lines_n) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert_eq!(lines_n, rows, "桶画像覆盖全档行数");
    assert_eq!(buckets.len(), crate::editor::find::FIND_BUCKETS);
    let hit_buckets: Vec<usize> = buckets
        .iter()
        .enumerate()
        .filter(|t| t.1 > &0)
        .map(|(i, _)| i)
        .collect();
    assert!(!hit_buckets.is_empty(), "有命中桶");
    let _ = input;
    drop(text);
}

/// F2：代际合并——先发起「test」（慢，全扫中），立即改「test2」，最终只落地 test2。
#[gpui::test]
fn find_big_doc_async_generation_discards_stale(cx: &mut TestAppContext) {
    let rows = 300_000usize;
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % 3 == 0 {
            lines.push("xxx test".to_string()); // 高频 test（~10 万命中，全扫较慢）
        } else {
            lines.push("xxxx".to_string());
        }
    }
    lines[rows - 2].push_str(" test2"); // 仅此一处 test2
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    // 先发「test」（慢）：起大档后台全扫。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    // 立即改「test2」：invalidate 起新代号 → 旧「test」结果即使晚到也不落地。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test2", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    // 泵到全部后台完成。
    cx.run_until_parked();
    cx.run_until_parked();
    let (_, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, "test2", "最终查询词 = test2");
    assert!(vis);
    assert_eq!(
        n, 1,
        "仅 test2 的 1 处命中落地（test 旧结果被代际丢弃；若旧结果泄漏 → n=200 红）"
    );
    let total = cx.update(|_, cx| ed.read(cx).test_find_total());
    assert_eq!(total, Some(1));
    let hl = cx.update(|_, cx| ed.read(cx).test_find_hit_lines());
    assert_eq!(hl, vec![rows - 2], "唯一命中落在追加 test2 的行");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// A7a：全部替换大档后台化（2026-12-05）——匹配扫描移后台线程 + 主线程单笔 Atomic
// 应用；小档同步路径零回归。判别式 = 撤后台化（`find_replace_all` 改回同步扫）红。
// ---------------------------------------------------------------------------

/// A7a 大档行数：远超 FIND_ASYNC_MAX_LINES(100k) 且不爆测试时间（每 5 行一处
/// needle ≈ 46k 命中，扫描/替换量级可控）。
const A7A_BIG_ROWS: usize = 230_000;

/// 构造 A7a 大档：首行与末行必含 needle（验证跨档首尾替换），其余每 5 行一处。
fn a7a_big_doc() -> String {
    let mut lines: Vec<String> = Vec::with_capacity(A7A_BIG_ROWS);
    for i in 0..A7A_BIG_ROWS {
        if i % 5 == 0 || i == A7A_BIG_ROWS - 1 {
            lines.push("xxxx needle yyyy".to_string());
        } else {
            lines.push("xxxx plain".to_string());
        }
    }
    lines.join("\n")
}

/// A7a-1 判别式：大档「全部替换」= **后台**（dispatch 返回时未同步应用）+ 泵后台后
/// **整档全量替换**（字节恒等 = 同步路径同语义，含匹配间原文保留/首尾命中）+ 一次
/// undo 全恢复 + 计数归 0。
/// 判别红：把 `find_replace_all` 改回同步扫 cap=None → dispatch 返回时文本已改 →
/// `editor_text == text` 断言红；`run_until_parked` 后非预期全量 → ② 红。
#[gpui::test]
fn find_replace_all_big_doc_background_deferred_then_applies_full(cx: &mut TestAppContext) {
    use std::time::Instant;
    let text = a7a_big_doc();
    let expected = text.replace("needle", "ZZ");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    type_replace(&host, cx, "ZZ");
    let ed = ed_of(&host, cx);

    let w = window_handle(cx);
    let t0 = Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let call_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // 判别式 ①（后台化）：dispatch 同步阶段只起后台任务、不阻塞不应用——此刻文本
    // 必须仍是原文。若同步全档扫+替换发生了，此处 `editor_text` 已含 "ZZ" → 红。
    assert_eq!(
        editor_text(&host, cx),
        text,
        "大档全部替换 dispatch 返回时不得同步应用（应后台化；call_ms={call_ms:.1}）"
    );

    // 泵后台扫描到完成 → 主线程单笔 Atomic 应用（全量替换，字节恒等 = 同步语义）。
    cx.run_until_parked();
    cx.run_until_parked();
    cx.run_until_parked();
    assert_eq!(
        editor_text(&host, cx),
        expected,
        "大档后台替换必须整档全量替换（含匹配间原文保留、首尾命中）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        0,
        "替换全部后匹配归 0"
    );

    // 一次 undo 全恢复（整批 = 单撤销单元）。
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), text, "一次 undo 恢复原文");
    let _ = input;
}

/// A7a-2 判别式：大档后台替换期间**用户编辑**（scan_epoch + buffer 版本双变）→ 旧
/// 扫描结果**不应用**（无半套/错位；用户可重按）。构造：dispatch 起后台替换 → 单个
/// exec tick 让后台任务取好旧快照并等待扫描 → 主线程 `insert_text`（epoch/版本双变）
/// → 泵后台到完成 → 代际守卫判 stale 丢弃 → 文本 = 原文+插入（"needle" 未被替换）。
/// 判别红：撤代际守卫（epoch 失配仍应用旧偏移）→ 对已编辑偏移应用旧结果 =
/// 错位替换/半套 → `after` 出现 "ZZ" 或 ≠ "XX{text}" → 红。
#[gpui::test]
fn find_replace_all_big_doc_stale_discards_on_edit(cx: &mut TestAppContext) {
    let text = a7a_big_doc();
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    type_replace(&host, cx, "ZZ");
    let ed = ed_of(&host, cx);

    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    // 一个 tick 推进后台任务到「取好旧快照 + 等待后台扫描」（应用回调尚未执行）——
    // 保证「编辑」发生在扫描与应用之间（确定性，不靠真实墙钟）。
    assert!(
        cx.executor().tick(),
        "replace-all 后台任务应可推进一 tick（快照取后即等待后台扫描）"
    );
    // 用户介入编辑：版本 + scan_epoch 双变 → 后台完成时代际守卫须判 stale 丢弃。
    // 输入落地后整匹配处于选中态，先塌缩光标到文首再插入，保证文本 == "XX"+原文。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| {
            e.set_caret_to(0);
            e.insert_text("XX", ecx);
        });
    });
    // 泵后台到完成：代际守卫 → 不应用（不做任何替换；防抖重扫另起，不影响文本）。
    cx.run_until_parked();
    cx.run_until_parked();
    cx.run_until_parked();
    let after = editor_text(&host, cx);
    assert!(
        !after.contains("ZZ"),
        "后台替换期间插入编辑 → 旧扫描结果不得应用（出现 ZZ = 应用了错误代际结果）"
    );
    assert_eq!(
        after,
        format!("XX{text}"),
        "编辑后的文本 = 原文+插入（needle 未被替换）"
    );
    let _ = input;
}

/// P2-2 判别式：大档后台全部替换期间**替换串被改写** → 派发时快照的旧替换串不再
/// 是用户当前意图 → 提交前守卫丢弃（不落盘旧替换、不启 undo 事务、复位单飞）。
/// 判别红：撤 `find_replace_text != repl` 守卫 → 旧替换落盘（文本出现 ZZZZ）→ 红。
#[gpui::test]
fn find_replace_all_big_doc_stale_discards_on_repl_change(cx: &mut TestAppContext) {
    let rows = 20_001usize;
    assert!(rows > config::limits::REPLACE_ALL_ASYNC_MIN_LINES);
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i == 0 || i == 15_000 {
                format!("line{i} test")
            } else {
                format!("line{i}")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "ZZZZ");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    // 后台期间替换串被改写（同步改状态，不等事件刷新，确定性落在扫描与提交之间）。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_find_replace_text("YYYY".to_string()));
    });
    cx.run_until_parked();
    cx.run_until_parked();
    cx.run_until_parked();
    let (after, inflight) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.text_string(), e.test_find_replace_all_inflight())
    });
    assert_eq!(
        after, text,
        "后台期间替换串变化 → 旧替换串结果不得落盘（文本保持原文）"
    );
    assert!(!inflight, "丢弃后单飞必须复位（按钮不滞留替换中）");
    let _ = input;
}

/// A7a-3 判别式：大档后台替换期间**关闭 find 条**（open/visible 守卫）→ 结果不应用。
/// dispatch 起后台任务后**同步** close_find（无任何泵后台）→ 后台完成时代际守卫判
/// open||visible 不成立 → 丢弃 → 文本保持原文。判别红：撤 open/visible 守卫 → 后台
/// 完成后仍对 closed 条应用替换 → 文本被改 → 红。
#[gpui::test]
fn find_replace_all_big_doc_stale_discards_on_close(cx: &mut TestAppContext) {
    let text = a7a_big_doc();
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    type_replace(&host, cx, "ZZ");
    let ed = ed_of(&host, cx);

    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    // 关条（open=false + visible=false；同步，后台完成时守卫拒绝应用）。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    cx.run_until_parked();
    cx.run_until_parked();
    cx.run_until_parked();
    assert_eq!(
        editor_text(&host, cx),
        text,
        "后台替换期间关条 → 结果不得应用（文本保持原文）"
    );
    let _ = input;
}

/// RPX 判别式：大档「全部替换」的**主线程提交毫秒级**（`finish_replace_all_background`
/// 的整树 O(1) 交换替代 `replace_region` 两次全档行扫，见 `find_replace_probe` B1 卡点
/// 取证 ≈4.2s）+ 新文本**逐字节恒等**（test→test666 手动期望）+ 一次 undo 全恢复 +
/// 派生一致（行宽统计后台补齐、查找重扫不残留 stale）。
/// 判别红：① 撤 `replace_text_full` 整树交换改回 `apply_edit_synced` 全行扫 → 240k 行
/// 提交墙钟 ~4200ms → `commit_ms < 200` 红；② 撤后台构建（主线程重新拼 240k span）→
/// `dispatch_ms < 100` 红（span 拼接 ≈0.43s）。
#[gpui::test]
fn find_replace_all_big_doc_async_commit_fast_and_byte_identical(cx: &mut TestAppContext) {
    use std::time::Instant;
    // 240k 行、每行 1 处 "test" → 240k 命中（> FIND_ASYNC_MAX_LINES，走大档后台路径）。
    let rows = 240_000usize;
    let text = replace_probe_doc(rows);
    let expected = text.replace("test", "test666");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let t0 = Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let dispatch_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // ①后台化判别：dispatch 同步阶段不回塞主线程（不拼 240k span、不扫全文）。
    assert!(
        dispatch_ms < 100.0,
        "大档全部替换 dispatch 主线程阻塞 {dispatch_ms:.1}ms ≥ 100ms（应后台化）"
    );

    // 泵到「已应用」（buffer 版本推进 = 主线程提交落地）。
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("大档全部替换应用落地超时");
        }
    }

    // ②主线程提交墙钟 < 200ms（整树 O(1) 交换判别）。
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    assert!(
        commit_ms < 200.0,
        "大档全部替换主线程提交墙钟 {commit_ms:.1}ms ≥ 200ms（应整树 O(1) 交换不做全行扫）"
    );
    // ③字节恒等：新文 = 手算 test→test666 全量替换（含匹配间原文保留、首尾命中）。
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(after_text, expected, "大档后台替换须逐字节恒等于手动期望");

    // ④派生一致：行宽统计后台补齐（替换后缓冲回抽样占位 → ensure_stats_completed 补齐）。
    let stats_ok = {
        let mut ok = false;
        for _ in 0..400 {
            if !cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()) {
                ok = true;
                break;
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            let _ = cx.refresh();
        }
        ok
    };
    assert!(stats_ok, "替换后行宽统计应后台补齐（stats_pending 不残留 stale）");

    // ⑤一次 undo 全恢复（大档新路径：Delta 3 整树 Rope 回退 O(1)，非 replace_region 重放）。
    focus(&host, cx);
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_apply {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("undo 落地超时");
        }
    }
    assert_eq!(
        editor_text(&host, cx),
        text,
        "一次 ctrl-z 应恢复原文（undo Edit 回路正确）"
    );
    // Delta 3 判别：undo 走整树 Rope 回退（<100ms），非 `replace_region` 两次全行扫。
    let undo_ms = cx.update(|_, cx| ed.read(cx).test_undo_rope_revert_ms());
    assert!(
        undo_ms < 100.0,
        "大档全部替换 undo 整树回退墙钟 {undo_ms:.1}ms ≥ 100ms（应 O(1) Rope 快照换回）"
    );
    // Delta 4：redo 走整树 Rope 换回（对称 `tx.redo_text`），逐字节 = 替换结果。
    focus(&host, cx);
    let v_after_undo = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-y").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_undo {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("redo 落地超时");
        }
    }
    assert_eq!(
        editor_text(&host, cx),
        expected,
        "一次 ctrl-y 应恢复替换结果（redo 整树 Rope 换回回路正确）"
    );
    // 再 ctrl-z 回原文（整树第三态闭环）。
    focus(&host, cx);
    let v_after_redo = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_redo {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("再次 undo 落地超时");
        }
    }
    assert_eq!(editor_text(&host, cx), text, "redo 后再 ctrl-z 应恢复原文");
    let _ = input;
}

/// RPX delta-1 判别式：**中等档（> 新阈值 20k、< 检索后台阈值 100k）**也走后台替换
/// 整链 + O(1) 提交（替换应用远比检索重，这个区间同步 `replace_region` 两次全行扫
/// 旧实测卡死源在 20k–旧阈值之间）。合成 40k 行×每行 1 处 "test"：
/// 判别红①（走新路径）：撤 `find_replace_all` 分流改回同步 → dispatch 内同步全扫+
/// 替换 → `dispatch_ms < 100` 红；判别红②（O(1) 提交）：改回 `apply_edit_synced` →
/// `commit_ms < 200` 红；判别红③（undo O(1)）：撤 Rope 快照 → `undo_ms < 100` 红。
#[gpui::test]
fn find_replace_all_mid_doc_async_path_below_find_scan_threshold(cx: &mut TestAppContext) {
    use std::time::Instant;
    // 40k 行，> REPLACE_ALL_ASYNC_MIN_LINES(20k) 且 < FIND_ASYNC_MAX_LINES(100k)。
    let rows = 40_000usize;
    let text = replace_probe_doc(rows);
    let expected = text.replace("test", "test666");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    let v_before = cx.update(|_, cx| ed.read(cx).version());
    let t0 = Instant::now();
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let dispatch_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        dispatch_ms < 100.0,
        "中等档全部替换 dispatch 主线程阻塞 {dispatch_ms:.1}ms ≥ 100ms（应走后台整链）"
    );

    // 泵到「已应用」（版本推进 = 主线程提交落地）。
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("中等档全部替换应用落地超时");
        }
    }
    let commit_ms = cx.update(|_, cx| ed.read(cx).test_replace_all_commit_ms());
    assert!(
        commit_ms < 200.0,
        "中等档全部替换主线程提交墙钟 {commit_ms:.1}ms ≥ 200ms（应 O(1) 整树交换）"
    );
    let after_text = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert_eq!(after_text, expected, "中等档后台替换须逐字节恒等于手动期望");
    // 前后行数不变（test→test666 无换行插入）。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).line_count()),
        rows,
        "替换不应改动行数（无换行插入/删除）"
    );

    // undo：整树 Rope 回退 <100ms + 逐字节回原文。
    focus(&host, cx);
    let v_after_apply = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_after_apply {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("undo 落地超时");
        }
    }
    assert_eq!(editor_text(&host, cx), text, "一次 ctrl-z 应恢复原文");
    let undo_ms = cx.update(|_, cx| ed.read(cx).test_undo_rope_revert_ms());
    assert!(
        undo_ms < 100.0,
        "中等档全部替换 undo 整树回退墙钟 {undo_ms:.1}ms ≥ 100ms（应 O(1) Rope 快照换回）"
    );
    let _ = input;
}

/// RPX delta-fix ISSUE-1 判别式：大档「全部替换」→ undo（整树 Rope 回退）后，行宽统计
/// 必须能**再次后台补全**（`editing.rs::undo` revert 分支复位 `stats_completion_attempted`，
/// 同 `apply_replace_all_swap` 前向提交姿势）——否则 `swap_rope` 置的 `stats_pending=true`
/// 永久滞留（横向量程保守 1.2×、max_line_chars 为采样值）。
/// 判别红：撤 revert 分支的 `stats_completion_attempted = false` →
/// `ensure_stats_completed` 被「已尝试过」门禁跳过 → undo 后 stats_pending 恒 true → ②红。
#[gpui::test]
fn find_replace_all_undo_re_completes_line_stats(cx: &mut TestAppContext) {
    let rows = 40_000usize; // > REPLACE_ALL_ASYNC_MIN_LINES(20k) → 走后台整链
    let text = replace_probe_doc(rows);
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input);
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);

    // ①替换落地 + 行宽统计后台补全完成（前置：确认替换本身能补全）。
    let v_before = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v_before {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("替换落地超时");
        }
    }
    let stats_ok_after_replace = {
        let mut ok = false;
        for _ in 0..400 {
            if !cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()) {
                ok = true;
                break;
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            let _ = cx.refresh();
        }
        ok
    };
    assert!(
        stats_ok_after_replace,
        "替换后行宽统计应后台补全（前置：前向提交的 stats_completion_attempted 复位）"
    );

    // ②undo（整树 Rope 回退）→ 文本恢复原文。
    focus(&host, cx);
    let v2 = cx.update(|_, cx| ed.read(cx).version());
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-z").unwrap());
    let mut pumps = 0u32;
    loop {
        let v = cx.update(|_, cx| ed.read(cx).version());
        if v > v2 {
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 6000 {
            panic!("undo 落地超时");
        }
    }
    assert_eq!(editor_text(&host, cx), text, "undo 后文本应恢复原文");

    // ③ undo 后统计必须**又能**后台补全（ISSUE-1 判别：撤 revert 分支复位行 → 恒 true 红）。
    let stats_ok_after_undo = {
        let mut ok = false;
        for _ in 0..600 {
            if !cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()) {
                ok = true;
                break;
            }
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            let _ = cx.refresh();
        }
        ok
    };
    assert!(
        stats_ok_after_undo,
        "undo 恢复后行宽统计应能再次后台补全（stats_pending 不得滞留 true）"
    );
    let _ = input;
}

/// RPX delta-fix ISSUE-1（2）判别式：**大档 >20k 触发 0 匹配「全部替换」** → payload=None
/// 早退路径必须复位 `find_replace_all_inflight` + 通知（按钮「替换中…」态不滞留）。
/// 判别红：该早退路径不复位 inflight（或移除复位+notify）→ `inflight` 恒 true = 按钮
/// 永久「替换中…」（`test_find_replace_all_inflight` 红）。
/// 注：notify 本身（调度自动重绘）在测试假窗口需显式 `refresh()` 才落帧、无法直接断言；
/// 本测试锁其上游不变式「任意一次替换发起→结束后 inflight 必复位」（按钮不滞留的真因）。
#[gpui::test]
fn find_replace_all_big_doc_zero_match_resets_inflight(cx: &mut TestAppContext) {
    let rows = 40_000usize; // > REPLACE_ALL_ASYNC_MIN_LINES(20k) → 走后台整链（payload=None 路径可达）
    let text = replace_probe_doc(rows);
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "zzz-not-in-doc", &input); // 0 匹配
    type_replace(&host, cx, "test666");
    let ed = ed_of(&host, cx);
    let w = window_handle(cx);
    let v_before = cx.update(|_, cx| ed.read(cx).version());

    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    // 发起后：单飞在途应立即置位（按钮进「替换中…」的驱动条件）。
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_all_inflight()),
        "大档 0 匹配全部替换发起后 inflight 应置 true"
    );
    // 泵到后台完成（0 匹配 → payload=None 早退：复位 + notify）。
    let mut pumps = 0u32;
    loop {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
        pumps += 1;
        if pumps > 1200 {
            break; // 不 panic：下面单独断言 inflight，避免把「后台慢」误记为复位失败
        }
        if !cx.update(|_, cx| ed.read(cx).test_find_replace_all_inflight()) {
            break;
        }
    }
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_all_inflight()),
        "大档 0 匹配全部替换结束后 inflight 必须复位（按钮不滞留『替换中…』）"
    );
    let v_after = cx.update(|_, cx| ed.read(cx).version());
    assert_eq!(
        v_after, v_before,
        "0 匹配全部替换不得推进版本（no-op）"
    );
    let _ = input;
}

/// F3：高频词（cap 触发）在 ≥50 万行档 → 桶密度画像存在、标尺标记覆盖全档（t_max ≥ 0.9）。
#[gpui::test]
fn find_big_doc_density_ruler_covers_full_doc(cx: &mut TestAppContext) {
    let rows = 500_000usize; // 满足「≥50 万行」规格
    let text = big_doc_text(rows, 7); // ~7 万命中 → cap 触发
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    type_query(&host, cx, "test", &input);
    // 大档后台：泵到完成。
    cx.run_until_parked();
    cx.run_until_parked();

    let (_, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis && q == "test");

    // 桶画像存在 + status 精确（全扫给精确 N，非 "200+"）。
    let (buckets, lines_n) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert_eq!(lines_n, rows, "桶画像覆盖全档行数");
    assert!(!buckets.is_empty());
    assert!(buckets.iter().any(|&h| h > 0), "有命中桶");
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("大档后台全扫应给精确总数");
    assert!(total > crate::editor::find::FIND_MATCH_CAP);
    assert_eq!(
        n,
        total,
        "B 全量收集：matches.len()=精确 total（导航放开全部 N，非 200 截断）"
    );
    let status = cx.update(|_, cx| ed.read(cx).test_find_status());
    assert_eq!(
        status,
        format!("1/{total}"),
        "全扫后 status 显示精确 total（非 200+）"
    );

    // 标尺密度标记覆盖全档：t_max ≥ 0.9（判别式：撤桶回退 individual → 200 命中聚档首
    // ~0.006 → 本断言红）。
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert!(!markers.is_empty(), "标尺应有密度标记");
    let ts: Vec<f32> = markers.iter().map(|m| m.t).collect();
    let t_max = ts.iter().cloned().fold(f32::MIN, f32::max);
    assert!(
        t_max >= 0.9,
        "标尺密度标记应覆盖全文尾部（t_max={t_max} < 0.9）"
    );
    let mid = ts.iter().filter(|&&t| (0.4..0.9).contains(&t)).count();
    assert!(mid > 0, "中后段应有密度标记（跨段分布）");
    // 当前命中 accent 单标记叠加（密度路径仍拨出当前命中）。
    let accent: Hsla = cx.update(|_, cx| ui::theme::Theme::global(cx).colors.accent.into());
    assert!(markers.iter().any(|m| m.color == accent));
    let _ = input;
    drop(text);
}

/// F4：小档同步路径不变——不产 total/buckets、individual marker 路径保留（既有
/// `overview_ruler_marks_find_hits` 已断言个体路径精确 t；此处锁「小档不产大档产物」）。
#[gpui::test]
fn find_small_doc_sync_path_no_buckets(cx: &mut TestAppContext) {
    let rows = 3_000usize;
    let mut lines: Vec<String> = (0..rows).map(|_| "xxxx".to_string()).collect();
    lines[7].push_str(" needle");
    lines[2_500].push_str(" needle");
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);

    let (_, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis && q == "needle");
    assert_eq!(n, 2);
    // 小档同步路径：不产大档产物（total=None、桶空）。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        None,
        "小档无精确 total"
    );
    let (buckets, _) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert!(
        buckets.is_empty(),
        "小档无桶画像 → individual marker 路径保留"
    );
    // individual marker：两处命中逐条标记、t 精确 = 行/总量（既有语义）。
    let markers: Vec<ui::scrollbar::ScrollbarMarker> =
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_overview_markers(ecx)));
    assert_eq!(markers.len(), 2, "个体路径 2 枚标记");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// 两阶段落地回归（2026-12-05 delta；判别式 = 撤阶段 A 早停/撤扫描中态/撤代际 → 红）
// ---------------------------------------------------------------------------

/// 单步驱动共享测试调度器（前台/后台任务各跑一步），直到 `ed.test_find_status() == want`
/// 或调度器空/超预算。返回是否看到 `want`。⚠️ tick 必须在 `cx.update` **之外**调用
/// （`cx.update` 持有 App RefCell，内部 tick 驱动任务再 `update_entity` = K167 借用 panic）。
fn tick_until_status(
    cx: &mut VisualTestContext,
    ed: &Entity<CodeEditor>,
    want: &str,
    budget: usize,
) -> bool {
    let be = cx.update(|_, app| app.background_executor().clone());
    for _ in 0..budget {
        let st = cx.update(|_, cx| ed.read(cx).test_find_status());
        if st == want {
            return true;
        }
        if !be.tick() {
            return false; // 调度器已空（A/B 都结束）
        }
    }
    false
}

/// P5：常见词两阶段——阶段 A 先毫秒早停落地「i/200+」，阶段 B 后台升级「i/精确N」+桶。
#[gpui::test]
fn find_big_doc_phase_a_fast_then_b_upgrades(cx: &mut TestAppContext) {
    let rows = 400_000usize;
    let text = big_doc_text(rows, 7); // ~5.7 万命中（cap 触发）
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx); // 查询词进状态
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx)); // 起两阶段
    });

    // 阶段 A 应「毫秒级早停」落地：单步驱动后台直到 status="1/200+"（唯一标识 A 的
    // capped 态：total=None + capped）。B（尾扫 400k 行）需数百 tick，故 A 先到；
    // 一出现即断，绝不 pump 到 B（判别式：撤阶段 A 早停 → 首结果等全扫 65s/数秒红）。
    let cap_plus = format!("1/{}+", crate::editor::find::FIND_MATCH_CAP);
    let a_seen = tick_until_status(cx, &ed, &cap_plus, 3000);
    assert!(
        a_seen,
        "阶段 A 应先进落地「i/200+」（常见词毫秒早停），不得等后台全扫"
    );
    let (_, vis, n, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(n, crate::editor::find::FIND_MATCH_CAP, "A 早停满 200 命中");
    assert!(vis);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        None,
        "A 尚未精确 total"
    );

    // 泵满 → 阶段 B 升级：status「i/精确N」、桶就绪、精确 total、**全量收集**。
    cx.run_until_parked();
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("B 应升级精确 total");
    assert!(total > crate::editor::find::FIND_MATCH_CAP);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{total}")
    );
    let (buckets, lines_n) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert_eq!(lines_n, rows);
    assert!(buckets.iter().any(|&h| h > 0), "B 产全档桶画像");
    // B 全量收集：matches.len()=精确 total（导航放开全部 N，非 200 截断）。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        total,
        "B 全量收集后 matches.len()=精确 total"
    );
    // 全量导航越过 200：连续 F3 到 idx 300（第 301 处命中）→ 落点命中文本 = test。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(300), "全量导航越过 200 到第 301 处（idx 300）");
    let cur = cur.expect("越 200 后仍应定位到当前命中");
    assert_eq!(&text[cur], "test", "落点命中文本 = test（真命中，非截断回绕）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("301/{total}"),
        "越 200 后 status 仍精确 i/N"
    );
    let _ = input;
    drop(text);
}

/// P6：稀有词大档在途 → status「扫描中…」（非「无匹配」）；完成精确 0 → 「无匹配」。
#[gpui::test]
fn find_big_doc_rare_word_inflight_shows_scanning(cx: &mut TestAppContext) {
    let rows = 300_000usize;
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for _ in 0..rows {
        lines.push("xxxx".to_string()); // 无任何 "zzz_none" 命中
    }
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("zzz_none", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx)); // 起大档后台（稀有词→全扫）
    });

    // 在途且 matches 空 → status 为「扫描中…」（判别式：撤扫描中态 → 显示「无匹配」红）。
    let st = cx.update(|_, cx| ed.read(cx).test_find_status());
    assert_eq!(st, "扫描中…", "稀有词大档在途不得显示「无匹配」");

    // 泵满：A 扫到 EOF（稀有词不早停）→ land_detailed 精确 0 → 「无匹配」。
    cx.run_until_parked();
    let st2 = cx.update(|_, cx| ed.read(cx).test_find_status());
    assert_eq!(st2, "无匹配", "扫描完成精确 0 命中才显示「无匹配」");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_total()), Some(0));
    let _ = input;
    drop(text);
}

/// P7：代际——阶段 A(test) 已展示后改 test2，旧 B(test) 不落地、新 A+B 覆盖为 test2。
#[gpui::test]
fn find_big_doc_phase_b_inflight_new_query_discards_old_b(cx: &mut TestAppContext) {
    let rows = 400_000usize;
    let mut lines: Vec<String> = Vec::with_capacity(rows);
    for i in 0..rows {
        if i % 7 == 0 {
            lines.push("xxxx test".to_string());
        } else {
            lines.push("xxxx".to_string());
        }
    }
    lines[rows - 2].push_str(" test2"); // 仅此一处 test2
    let text = lines.join("\n");
    drop(lines);

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    // 先「test」：阶段 A 落地 200（常见词早停），此刻 B(test) 尾扫在途。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    let cap_plus = format!("1/{}+", crate::editor::find::FIND_MATCH_CAP);
    let a_seen = tick_until_status(cx, &ed, &cap_plus, 3000);
    assert!(a_seen, "阶段 A 应先展示 test 的「i/200+」（B 在途）");
    let (_, _, n0, _, q0) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q0, "test", "阶段 A 应先展示 test 结果");
    assert_eq!(
        n0,
        crate::editor::find::FIND_MATCH_CAP,
        "A 展示 200 命中（B 在途）"
    );

    // 立即改「test2」：invalidate 起新代号 → 旧 B(test) 不落地；旧 A 保留展示直至新 A 到达。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test2", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    // 泵满 → 新 A+B(test2) 落地，最终为 test2 唯一命中（判别式：撤代际 → 旧 B(test)
    // 的精确 total/桶会覆盖 test2 结果，n=200/status 非 1/1 → 红）。
    cx.run_until_parked();
    let (_, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, "test2", "最终查询词 = test2");
    assert_eq!(n, 1, "仅 test2 唯一命中落地");
    assert!(vis);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_total()), Some(1));
    let hl = cx.update(|_, cx| ed.read(cx).test_find_hit_lines());
    assert_eq!(hl, vec![rows - 2], "命中行 = 追加 test2 的行");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// 2026-12-07 delta：中档 ≤100k 行同步路径命中超 cap → 复用既有后台续扫升级精确 total/桶
// （「200+」永远是过渡态）。判别式 = 撤「同步分支 capped → start_find_background」→
// 泵满后仍停在「i/200+」→ 红。
// ---------------------------------------------------------------------------

/// 中档文档（≤100k 行、走**同步**路径）命中超 cap：同步先落地「1/200+」过渡态，随后
/// 复用既有后台续扫（`start_find_background`）升级「1/精确N」+ 桶标尺——低阈缩样：
/// 5k 行 × 每 10 行一处 test ≈ 500 命中。同步首落不闪「扫描中…」。
#[gpui::test]
fn find_mid_doc_sync_capped_background_upgrades_precise(cx: &mut TestAppContext) {
    let rows = 5_000usize;
    let text = big_doc_text(rows, 10); // ~500 命中 > cap(200)；行数 ≤ 100k → 同步路径
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    // 同步首落 + 起后台续扫（探针固定驱动；此刻未 pump → 后台阶段 A/B 尚未落地）。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    // 同步首落「i/200+」过渡态：cap 截断 200 命中、无精确 total（不得闪「扫描中…」）。
    let (_, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis && q == "test");
    assert_eq!(n, crate::editor::find::FIND_MATCH_CAP, "同步 cap 截断收集 200 命中");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{}+", crate::editor::find::FIND_MATCH_CAP),
        "同步首落显示「i/200+」过渡态（不闪「扫描中…」）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        None,
        "同步首落尚未精确 total"
    );

    // 泵后台续扫 → 阶段 B 升级：「1/精确N」+ 全档桶画像 + **全量收集**。
    cx.run_until_parked();
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("后台续扫应升级精确 total");
    assert_eq!(total, rows / 10, "精确 total = 全档真实命中数");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{total}"),
        "后台续扫后 status 显示精确 total（200+ 被取代）"
    );
    let (buckets, lines_n) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert_eq!(lines_n, rows, "桶画像覆盖全档行数");
    assert!(buckets.iter().any(|&h| h > 0), "后台续扫产全档桶画像");
    // B 全量收集：matches.len()=精确 total（导航放开全部 N，非 200 截断；判别式：
    // 撤全量收集（count-only）→ 此处 n 仍为 200 → 红）。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        total,
        "B 全量收集后 matches.len()=精确 total"
    );
    // 全量导航越过 200：连续 F3 到 idx 300（第 301 处命中）→ 落点命中文本 = test。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(300), "全量导航越过 200 到第 301 处（idx 300）");
    let cur = cur.expect("越 200 后仍应定位到当前命中");
    assert_eq!(&text[cur], "test", "落点命中文本 = test（真命中，非截断回绕）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("301/{total}"),
        "越 200 后 status 仍精确 i/N"
    );
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// 2026-12-07 delta 2：后台续扫从「只计 total/桶」升级为「**收集剩余全部匹配** + 全量
// 落地 + 导航放开全部 N」（对齐 VS Code）。全量收集有 `FIND_FULL_COLLECT_MAX_MATCHES`
// 护栏，超限优雅降级为「前 200 导航 + 精确 total/桶」（本测试）。
// 判别式 = 撤全量收集（count-only）→ 导航越 200 处红（见 `find_mid_doc_...` /
// `find_cap_truncates_and_status`）；撤降级分支（恒全量收集）→ matches 超护栏红。
// ---------------------------------------------------------------------------

/// 全量收集护栏（`FIND_FULL_COLLECT_MAX_MATCHES`）：病态高频词命中 > 护栏 → **优雅
/// 降级**——保持「前 200 导航 + 精确 total/桶」（count-only，matches 不撑破内存），
/// 不收集全量；整档标尺（桶画像）仍覆盖全档。
/// 判别红：撤降级分支（恒全量收集）→ 60 万命中全进 matches（内存无界）→ 红。
#[gpui::test]
fn find_full_collect_guard_degrades_preserves_front_and_count(cx: &mut TestAppContext) {
    // 1000 行 × 每行 600 个 "test" = 600,000 命中 > 护栏 500,000；行数 ≤ 100k → 同步路径。
    let rows = 1_000usize;
    let hits_per_row = 600usize;
    let text = vec!["test".repeat(hits_per_row); rows].join("\n");
    let total_hits = rows * hits_per_row; // 600_000
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "test", &input); // settle 泵满后台全量收集 → 超护栏降级

    let n = cx.update(|_, cx| ed.read(cx).test_find_state().2);
    assert_eq!(
        n,
        crate::editor::find::FIND_MATCH_CAP,
        "降级：matches 保持前 200 导航（超护栏不收集全量）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(total_hits),
        "降级仍给精确 total=600000（count-only）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/600000",
        "降级 status 显示精确 total（非 200+）"
    );
    // 降级导航仍在前 200 内回绕（0 向前 → idx 199；不得放开到 599999）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let idx = cx.update(|_, cx| ed.read(cx).test_find_state().3);
    assert_eq!(
        idx,
        Some(crate::editor::find::FIND_MATCH_CAP - 1),
        "降级导航限前 200 回绕"
    );
    // 降级仍产整档桶画像（标尺覆盖全档）。
    let (buckets, lines_n) = cx.update(|_, cx| ed.read(cx).test_find_buckets());
    assert_eq!(lines_n, rows, "降级仍覆盖全档行数");
    assert!(buckets.iter().any(|&h| h > 0), "降级仍产全档桶画像");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// 2026-12-07 delta 3（评审 NIT/ISSUE-LOW 修正 1+2）：落地前的内容选择 take 裁决。
// 修正 1（A 落地）：触顶行本身命中 >200 时 `part.matches` 已按收集上界收满触顶行尾部
// （可达护栏 500k），A 只落前 cap 200（status「i/200+」与 step 上限一致；全量保留在
// part 供 B 全量/降级落地）。判别红 = 撤 A 的 `take(cap)` → A 落地 matches.len()=250 > cap。
// ---------------------------------------------------------------------------

/// P5 判别式·A 落地限前 cap：行 0 = 250 个 "test"（触顶行本身命中 >200），阶段 A 早停
/// 落地「i/200+」时必须只收前 200（触顶行尾部不得泄进执行匹配表——否则 status「i/200+」
/// 与 step 回绕上限 matches.len()=250 不一致）；全量 `part.matches`（含触顶行尾部）仍由
/// 阶段 B 完整收集 + 精确 total 升级（>= 250 + 稀疏行命中）。
#[gpui::test]
fn find_big_doc_phase_a_takes_cap_when_top_line_over_cap(cx: &mut TestAppContext) {
    let rows = 400_000usize; // > 100k → 直接走大档后台（A 先落地、B 续扫数百 tick 才完成）
    let every = 7usize;
    let top_hits = 250usize; // 行 0：250 个 "test"，单行命中 > cap(200)
    let mut text = format!("{}\n", "test ".repeat(top_hits));
    let rest_hits = (rows + every - 1) / every;
    text.push_str(&big_doc_text(rows, every));
    let total_hits = top_hits + rest_hits;
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx); // 查询词进状态
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx)); // 起两阶段
    });

    // 阶段 A 毫秒早停落地「i/200+」→ 此刻 matches.len() 必须 = cap 200（触顶行走尾部
    // 尾收不得泄进 A 的落地匹配表）。判别红：撤 A `take(cap)` → 此处 n=250 > cap。
    let cap_plus = format!("1/{}+", crate::editor::find::FIND_MATCH_CAP);
    let a_seen = tick_until_status(cx, &ed, &cap_plus, 3000);
    assert!(a_seen, "阶段 A 应先进落地「i/200+」（常见词毫秒早停）");
    let (_, vis, n, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis, "A 落地即可见");
    assert_eq!(
        n,
        crate::editor::find::FIND_MATCH_CAP,
        "A 落地只收前 cap 200（触顶行 250 命中尾部不得泄进 matches）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        cap_plus,
        "A 状态「i/200+」与 step 上限（前 200）一致"
    );

    // 泵满 → 阶段 B 从 `part` 全量收集（含触顶行尾部）+ 精确 total 升级。
    cx.run_until_parked();
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("B 应升级精确 total");
    assert_eq!(total, total_hits, "精确 total = 行 0 250 + 稀疏行命中");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().2),
        total,
        "B 全量收集后 matches.len()=精确 total（含触顶行尾部，A 未丢全量）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{total}"),
        "B 升级精确 total"
    );
    // 全量导航越过 200 到第 301 处 → 落点命中文本 = test。
    for _ in 0..300 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(300), "全量导航越过 200 到第 301 处（idx 300）");
    let cur = cur.expect("越 200 后仍应定位到当前命中");
    assert_eq!(&text[cur], "test", "落点命中文本 = test（真命中，非截断回绕）");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// 2026-12-07 delta 3（修正 2）：稀有词分支 + 末行无尾换行 + 单行命中 >cap（≤ 护栏）
// 的场景——`at_cap` 不在阶段 1 置位（cap 首个越过发生在无 `\n` 尾行、走正则逐行尾
// 处理、整行计数后不判 cap）→ 落入稀有词分支（非两阶段 B）：一次性全量 `land_detailed`
// （matches.len()=N + 精确 total/桶 + 全量导航）。
// 判别红 = 若 `at_cap` 误置 → 走两阶段 B（A 落「i/200+」再分块续扫），不落入本分支
// （可见态/观感差异）。真正 > 护栏（500k）的稀有词尾行降级「前 200 + count-only」由
// 代码审查 + 注释标注（见 find_goto 稀有词分支裁决；不必造 60 万命中单行夹具）。
// ---------------------------------------------------------------------------

/// 修正 2·稀有词分支可及性 + 全量落地：正则 + 末行无尾换行 + 单行命中 >cap（300）但
/// ≤ 护栏——`at_cap=false` → 稀有词分支（非两阶段 B），一次性全量落地：
/// matches.len()=精确 N、status「i/精确N」、导航放开全部 N（F3 可到第 N 处）。
#[gpui::test]
fn find_rare_word_last_line_no_newline_over_cap_full_lands(cx: &mut TestAppContext) {
    // 前 3 行各 1 个 "a"（<cap）+ 末行无尾换行 300 个 "a" = 303 命中（>cap ≤ 护栏）。
    let last_line_hits = 300usize;
    let text = format!("a\na\na\n{}", "a".repeat(last_line_hits)); // 6B 前缀 + 300B 尾行
    let total_hits = 3 + last_line_hits; // 303
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)); // 正则路径（逐行尾处理）
    });
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("a", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    cx.run_until_parked(); // 泵满后台单飞 → 稀有词分支一次落地

    let (_, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis && q == "a");
    assert_eq!(
        n, total_hits,
        "稀有词分支全量落地：matches.len()=精确 N（末行单行 300 命中全收）"
    );
    assert_eq!(cur, Some(0), "首个匹配为当前");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(total_hits),
        "稀有词分支给精确 total"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{total_hits}"),
        "status i/精确N"
    );
    // 字节演算（K143）：前缀 "a\na\na\n" = 6B（a@0,2,4 + \n@1,3,5）；尾行起 @6、300 个 'a'
    // 落 6..306。匹配升序：idx 0..2 = 前三行 'a'，idx ≥ 3 = 尾行（idx i → 起点 6+(i-3)）。
    // 末命中 idx 302 → 起点 6+299=305..306。全量导航到第 N 处：F3 连续 total_hits-1 次。
    for _ in 0..(total_hits - 1) {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().3, e.test_find_current_range())
    });
    assert_eq!(idx, Some(total_hits - 1), "导航放开全部 N（至第 N 处）");
    assert_eq!(cur, Some(305..306), "末命中落点 = 末行末 'a'（字节 305）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("{total_hits}/{total_hits}"),
        "回绕到末位 i=N"
    );
    let _ = input;
}

// ---------------------------------------------------------------------------
// 2026-12-24 查找 P0：后台 A/B 落地不回跳 + 159k 行档异步路由/关闭取消
// ---------------------------------------------------------------------------

/// 判别式·后台阶段 B 落地不得回跳：阶段 A 落地「i/200+」后用户导航到第 31 个命中，
/// 阶段 B 全量收集落地时必须保留 current（idx 30）/光标/滚动，不得拉回首命中。
/// 撤 `should_focus_first`/`land` 保持语义（回 focus_first=true）→ current 回 Some(0) 红。
#[gpui::test]
fn find_big_doc_phase_b_land_keeps_user_navigation(cx: &mut TestAppContext) {
    let rows = 160_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7); // ~2.3 万命中；阶段 A 早停 200，B 续扫全档
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    let cap_plus = format!("1/{}+", crate::editor::find::FIND_MATCH_CAP);
    assert!(
        tick_until_status(cx, &ed, &cap_plus, 3000),
        "阶段 A 应先落地「i/200+」（B 仍在途）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        None,
        "阶段 A 落地时 B 尚未完成精确 total"
    );

    // 用户导航到第 31 个命中（0 → 30），光标/滚动随 find_next 更新。
    for _ in 0..30 {
        cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    }
    let (idx, range, pos, scroll) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().3,
            e.test_find_current_range(),
            e.cursor_position(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(idx, Some(30), "导航后 current=idx 30");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("31/{}+", crate::editor::find::FIND_MATCH_CAP),
        "导航后阶段 A 状态显示 31/200+"
    );

    // 泵阶段 B 到精确 total 落地（期间零用户输入）。
    let mut landed = false;
    for _ in 0..3000 {
        if cx.update(|_, cx| ed.read(cx).test_find_total().is_some()) {
            landed = true;
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    assert!(landed, "阶段 B 应落地精确 total");
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("B 精确 total");
    assert!(total > crate::editor::find::FIND_MATCH_CAP);

    let (idx_after, range_after, pos_after, scroll_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_state().3,
            e.test_find_current_range(),
            e.cursor_position(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(idx_after, Some(30), "阶段 B 落地不得把 current 拉回首命中");
    assert_eq!(range_after, range, "阶段 B 落地不得改动当前命中区间");
    assert_eq!(pos_after, pos, "阶段 B 落地不得移动光标");
    assert_eq!(scroll_after, scroll, "阶段 B 落地不得改变滚动位置");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("31/{total}"),
        "B 落地后 status 保留当前序 i=31 并升级精确 total"
    );
    let _ = input;
    drop(text);
}

/// 构造成 159,350 行 / ≈6.7MB 的 Rust 风格大档（贴近用户 `大文档测试.rs` 7.1MB 规模），
/// 仅 `rare_row` 含目标稀有 s 词 `test_desired_scroll_px`（忽略大小写含 s）。
fn big_159k_rust_like_doc() -> (String, usize) {
    const ROWS: usize = 159_350;
    const FILLER: &str = "    let value = compute_something(index);";
    let rare_row = ROWS / 2;
    let mut text = String::with_capacity(ROWS * (FILLER.len() + 1));
    for i in 0..ROWS {
        if i == rare_row {
            text.push_str("pub fn test_desired_scroll_px() {}");
        } else {
            text.push_str(FILLER);
        }
        if i + 1 < ROWS {
            text.push('\n');
        }
    }
    (text, rare_row)
}

/// 判别式·159k 行大档异步路由：输入含 s 的稀有词主线程调用 <100ms、立即「扫描中…」
/// （旧 200k 阈值走同步 → 调用阻塞且直接出结果，红）；后台落地 hit 行/精确 total 正确、
/// 最近命中为首个。随后对常见词起后台扫并同步关条 → 残留扫描不得拉回幽灵高亮/状态。
#[gpui::test]
fn find_159k_doc_async_rare_s_word_nonblocking_and_cancel_closes_cleanly(
    cx: &mut TestAppContext,
) {
    use std::time::Instant;
    let (text, rare_row) = big_159k_rust_like_doc();
    assert!(
        text.matches('\n').count() + 1 > config::limits::FIND_ASYNC_MAX_LINES,
        "159,350 行必须超过大档门限"
    );
    assert!(text.len() > 6_000_000, "合成档应 ≈6.7MB（贴近真夹具 7.1MB）");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);

    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test_desired_scroll_px", window, scx));
    });
    settle(cx);
    let t0 = Instant::now();
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    let call_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        call_ms < 100.0,
        "159k/6.7MB 档同步调用主线程阻塞 {call_ms:.1}ms ≥ 100ms（应后台化）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "扫描中…",
        "159k 档应走后台异步（旧 200k 阈值同步路径直接落地 → 非「扫描中…」红）"
    );
    let (_, _, n_before, _, _) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(n_before, 0, "后台落地前不得残留旧结果");

    let mut landed = false;
    for _ in 0..3000 {
        cx.run_until_parked();
        let _ = cx.refresh();
        if cx.update(|_, cx| ed.read(cx).test_find_total().is_some()) {
            landed = true;
            break;
        }
    }
    assert!(landed, "159k 稀有 s 词后台扫描应落地");
    let (_, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis);
    assert_eq!(q, "test_desired_scroll_px");
    assert_eq!(n, 1, "唯一命中落地");
    assert_eq!(cur, Some(0), "首次落地聚焦首个");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_total()),
        Some(1),
        "奇数/后台落地精确 total"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_hit_lines()),
        vec![rare_row],
        "命中行 = 稀有词所在行"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "1/1"
    );

    // 取消/关条守卫：常见词起后台扫后同步关条，后台完成不得复活幽灵高亮/结果。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("let value", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| {
            e.test_find_scan_now(window, ecx);
            e.close_find(window, ecx);
        });
    });
    for _ in 0..4 {
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    let (open, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(!open, "关条后 open=false");
    assert!(!vis, "关条后不得幽灵高亮");
    assert_eq!(n, 0, "关条后 matches 清空且后台结果不落地");
    assert_eq!(cur, None);
    assert_eq!(q, "let value");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_total()), None);
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// F1b1：查找起点 = 当前光标/选区（对齐 VSCode）；打开/回忆不移动不滚；
// 输入锚后下一匹配；selection 驱动导航；视口内 reveal no-op；大档 pending。
// ---------------------------------------------------------------------------

/// 中部长文档：光标+滚动在中部（视口内），输入词 → current = 锚后匹配（非顶部首匹配），
/// status 为文档序 1-based 绝对序号，selection 为完整匹配，视口/滚动不变。
#[gpui::test]
fn find_type_mid_doc_anchors_after_cursor_no_jump(cx: &mut TestAppContext) {
    let rows = 1000usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 10 == 0 {
                format!("line {i} update value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);

    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(501, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(495);
        });
    });
    settle(cx);
    let (scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_text_scroll_top(), e.viewport_top_line())
    });
    assert!(top_before > 100, "前置：视口应在文档中部（top={top_before}）");

    let input = open_find(&host, cx);
    type_query(&host, cx, "update", &input);

    let (matches, cur_range, sel, status, scroll_after, top_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
            e.test_text_scroll_top(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(matches.len(), 100, "1000 行每 10 行一处 update → 100 匹配");
    let expect_idx = matches
        .iter()
        .position(|m| m.start >= anchor)
        .expect("锚后应有匹配");
    assert_eq!(expect_idx, 51, "锚在行 501 → 下一匹配在行 510（idx 51）");
    assert_eq!(
        cur_range,
        Some(matches[expect_idx].clone()),
        "current = 锚后匹配（不是顶部首匹配）"
    );
    assert_eq!(sel, matches[expect_idx], "selection 为完整匹配区间");
    assert_eq!(
        status,
        format!("{}/{}", expect_idx + 1, matches.len()),
        "status 为文档序 1-based 绝对序号"
    );
    assert_eq!(scroll_after, scroll_before, "目标已在视口内 → 滚动不变");
    assert_eq!(top_after, top_before, "目标已在视口内 → 视口顶不变");
}

/// 关条后移光标（匹配内部）并滚动到中部，再 Ctrl+F 回忆旧词：按 Inspect 设 current
/// （相交匹配）、不移动 selection、不滚动。
#[gpui::test]
fn find_open_old_query_keeps_selection_and_viewport(cx: &mut TestAppContext) {
    let rows = 400usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 10 == 0 {
                format!("line {i} update value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "update", &input);

    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    // 行 150 = "line 150 update value"；字符列 12 落在 "update" 内部（9..15）。
    let caret = cx.update(|_, cx| ed.read(cx).offset_for_line_col(150, 12));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(caret);
            e.scroll_to_line(145);
        });
    });
    settle(cx);
    let (sel_before, scroll_before, top_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.selection().range(),
            e.test_text_scroll_top(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(sel_before, caret..caret, "前置：光标塌缩在行 150 匹配内部");
    assert!(top_before > 100, "前置：视口在中部");

    let _input2 = open_find(&host, cx);
    let (matches, cur_range, sel_after, scroll_after, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_status(),
        )
    });
    assert_eq!(matches.len(), 40, "400 行每 10 行一处 update → 40 匹配");
    assert_eq!(
        cur_range,
        Some(matches[15].clone()),
        "Inspect：current = 与选区相交的匹配（行 150）"
    );
    assert_eq!(sel_after, sel_before, "打开回忆不移动 selection");
    assert_eq!(scroll_after, scroll_before, "打开回忆不滚动");
    assert_eq!(status, "16/40", "current 用文档序 1-based 绝对序号");
}

/// 光标在末匹配之后，full settled 输入 → 无锚后候选则回绕首匹配并 reveal（视口外）。
#[gpui::test]
fn find_type_no_match_after_anchor_wraps_full(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80).map(|i| format!("needle-{i}")).collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(text.len());
            e.test_scroll_to_bottom();
        });
    });
    settle(cx);
    let top_before = cx.update(|_, cx| ed.read(cx).viewport_top_line());
    assert!(top_before > 0, "前置：视口在底部（top={top_before}）");
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    let (cur, sel, status, top_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(
        cur,
        Some(0..6),
        "锚在末匹配之后 → full settled 回绕首匹配"
    );
    assert_eq!(sel, 0..6, "回绕目标选中完整匹配");
    assert_eq!(status, "1/80");
    assert_eq!(top_after, 0, "首匹配在视口外 → reveal 滚回顶部可见");
}

/// Enter/Prev 以 selection 为锚：视口内不滚、完整匹配选中；远端目标（视口外）才滚动。
#[gpui::test]
fn find_enter_prev_selection_driven(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80)
        .map(|i| {
            if i % 10 == 0 {
                format!("row {i} needle")
            } else {
                format!("row {i} plain")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    // 光标放在行 20 匹配内部（严格 MoveAfter 跳过当前匹配 → 落行 30）。
    let mid_match = cx.update(|_, cx| {
        let e = ed.read(cx);
        e.offset_for_line_col(20, 9)
    });
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(mid_match);
            e.scroll_to_line(15);
        });
    });
    settle(cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    let (matches, top0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_matches(), e.viewport_top_line())
    });
    assert_eq!(matches.len(), 8, "8 处 needle（行 0/10/…/70）");
    let (cur, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.selection().range())
    });
    assert_eq!(
        cur,
        Some(matches[3].clone()),
        "光标在行 20 匹配内部 → MoveAfter 落下一匹配（行 30，idx 3）"
    );
    assert_eq!(sel, matches[3], "输入落地选中完整匹配");
    assert_eq!(top0, 15, "目标行 30 在视口内 → 不滚");

    // Enter（下一）：行 30 → 行 40（idx 4）；视口内不滚。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (cur, sel, top1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(cur, Some(matches[4].clone()), "Enter 按 selection.end 走下一个");
    assert_eq!(sel, matches[4], "Enter 选中完整匹配");
    assert_eq!(top1, top0, "目标在视口内 → Enter 不滚动");

    // Prev：行 40 → 行 30（idx 3）；视口内不滚。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur, sel, top2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(cur, Some(matches[3].clone()), "Prev 按 selection.start 退回上一个");
    assert_eq!(sel, matches[3], "Prev 选中完整匹配");
    assert_eq!(top2, top0, "目标在视口内 → Prev 不滚动");

    // Prev：行 30 → 行 20（idx 2，仍在视口内 top=15）→ 不滚。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let top3 = cx.update(|_, cx| ed.read(cx).viewport_top_line());
    assert_eq!(top3, top0, "行 20 仍在视口内 → 不滚");
    // Prev：行 20 → 行 10（idx 1，视口外）→ 滚动使其可见。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur, sel, top4) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.viewport_top_line(),
        )
    });
    assert_eq!(cur, Some(matches[1].clone()), "Prev 到行 10");
    assert_eq!(sel, matches[1], "远端目标选中完整匹配");
    assert!(
        top4 <= 10 && 10 < top4 + 60,
        "视口外目标应滚入可见区（variant top={top4}，原 top={top0}）"
    );
    let _ = input;
}

/// 闭条后光标在中间，F3 → 按当前位置 selection 锚找下一匹配（非跳首匹配）。
#[gpui::test]
fn find_f3_closed_from_cursor_uses_selection_anchor(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80)
        .map(|i| {
            if i % 10 == 0 {
                format!("row {i} needle")
            } else {
                format!("row {i} plain")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);

    // 光标移到行 15（行 10 匹配之后、行 20 匹配之前）并滚到中部。
    let caret = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(caret);
            e.scroll_to_line(10);
        });
    });
    settle(cx);
    let scroll_before = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());

    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (matches, cur, sel, status, scroll_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
            e.test_text_scroll_top(),
        )
    });
    assert_eq!(matches.len(), 8, "8 处 needle");
    assert_eq!(
        cur,
        Some(matches[2].clone()),
        "闭条 F3：按 selection 锚走下一匹配（行 20，idx 2），不跳首匹配"
    );
    assert_eq!(sel, matches[2], "F3 选中完整匹配");
    assert_eq!(status, "3/8", "status 为文档序绝对序号");
    assert_eq!(scroll_after, scroll_before, "目标行 20 在视口内 → 不滚");
    let _ = input;
}

/// 大档异步：阶段 A 前缀 200 个全在锚前 → A 无锚后候选 → current=None、不选不滚、
/// status `?/200+`；阶段 B 完整落地后解析锚后匹配并给精确 total。
#[gpui::test]
fn find_big_doc_phase_a_pending_anchor_waits_b(cx: &mut TestAppContext) {
    let rows = 160_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7); // 每 7 行一处 test；前 200 个仅在行 0..1393
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);

    // 光标/视口放中部（行 100000，远在前 200 命中之后；目标行 100002 在视口内）。
    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(100_000, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(99_999);
        });
    });
    settle(cx);
    let (sel_before, scroll_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.selection().range(), e.test_text_scroll_top())
    });
    let input = open_find(&host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    let pending_status = format!("?/{}+", crate::editor::find::FIND_MATCH_CAP);
    assert!(
        tick_until_status(cx, &ed, &pending_status, 3000),
        "阶段 A 应有前缀但锚后无候选 → status「?/200+」"
    );
    let (cur_a, sel_a, scroll_a, status_a) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_status(),
        )
    });
    assert_eq!(cur_a, None, "A 无锚后候选 → current=None");
    assert_eq!(sel_a, sel_before, "A 不选匹配（selection 不变）");
    assert_eq!(scroll_a, scroll_before, "A 不滚动（视口不变）");
    assert_eq!(status_a, pending_status, "A 显示 ?/200+");

    // 泵阶段 B 到精确 total 落地。
    let mut landed = false;
    for _ in 0..3000 {
        if cx.update(|_, cx| ed.read(cx).test_find_total().is_some()) {
            landed = true;
            break;
        }
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    assert!(landed, "阶段 B 应落地精确 total");
    let total = cx
        .update(|_, cx| ed.read(cx).test_find_total())
        .expect("B 精确 total");
    assert!(total > 200, "大档 total 应远大于前缀 cap");
    let (matches, cur_b, sel_b, scroll_b, status_b) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_status(),
        )
    });
    let expect_idx = matches
        .iter()
        .position(|m| m.start >= anchor)
        .expect("完整匹配表应有锚后匹配");
    assert_eq!(
        cur_b,
        Some(matches[expect_idx].clone()),
        "B 完整后解析锚后匹配（非回绕首匹配）"
    );
    assert_eq!(sel_b, matches[expect_idx], "B 选中完整匹配");
    assert_eq!(
        status_b,
        format!("{}/{}", expect_idx + 1, total),
        "B status 用精确 total 与绝对序号"
    );
    assert_eq!(scroll_b, scroll_before, "B 目标在视口内 → 仍不滚动");
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// F1b2：显式光标/选区变化同步查找锚点（VSCode `_startPosition`）；find 自身选中不更新锚。
// ---------------------------------------------------------------------------

/// 查找栏打开后键盘显式移动光标 → 锚点跟随新光标；连续输入（find 自身选中匹配改变
/// selection）不得反向污染锚点。
#[gpui::test]
fn find_anchor_follows_explicit_keyboard_cursor_move(cx: &mut TestAppContext) {
    let rows = 30usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 10 == 0 {
                format!("line {i} xy value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);

    // 打开时锚在行 0；键盘下移 15 行到行 15（行 10 匹配之后、行 20 匹配之前）。
    for _ in 0..15 {
        cx.update(|window, cx| {
            ed.update(cx, |e, ecx| e.test_arrow(false, 0, 1, window, ecx));
        });
    }
    settle(cx);
    let line15 = cx.update(|_, cx| ed.read(cx).offset_for_line_col(15, 0));
    let sel_after_arrow = cx.update(|_, cx| ed.read(cx).selection().range());
    assert_eq!(
        sel_after_arrow,
        line15..line15,
        "前置：键盘下移后光标在行 15 行首"
    );

    // 输入单字「x」→ MoveAfter 新锚点（行 15）→ 当前命中行 20（idx 2，而非旧锚的行 0）。
    type_query(&host, cx, "x", &input);
    let (matches_x, cur_x, sel_x) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
        )
    });
    assert_eq!(matches_x.len(), 3, "3 处 x（行 0/10/20）");
    assert_eq!(
        cur_x,
        Some(matches_x[2].clone()),
        "锚点已随键盘移动更新到行 15 → 命中行 20"
    );
    assert_eq!(sel_x, matches_x[2], "find 选中完整匹配（只含单字 x）");

    // 再输入「y」成「xy」：find 上一步选中使 selection.head 落在 x 匹配尾（x.start+1）；
    // 若 find 自身选中污染锚点，MoveAfter 会跳过行 20 的 xy 并回绕行 0 首匹配。
    type_query(&host, cx, "xy", &input);
    let (matches_xy, cur_xy, sel_xy) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
        )
    });
    assert_eq!(matches_xy.len(), 3, "3 处 xy（行 0/10/20）");
    assert_eq!(
        cur_xy,
        Some(matches_xy[2].clone()),
        "find 自身选中未污染锚点：仍从行 15 锚命中行 20（不回绕行 0）"
    );
    assert_eq!(sel_xy, matches_xy[2], "当前命中仍为行 20 的 xy");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        "3/3",
        "status 仍为文档序绝对序号 3/3"
    );
    let _ = input;
}

/// 查找栏打开后鼠标点击编辑器 → 锚点跟随点击位置（行 8）→ 输入查询命中其后首个匹配
/// （行 10），而非打开时的旧锚（行 0）。
#[gpui::test]
fn find_anchor_follows_explicit_mouse_click(cx: &mut TestAppContext) {
    let rows = 15usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 5 == 0 {
                format!("line {i} xy value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);

    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let line8 = cx.update(|_, cx| ed.read(cx).offset_for_line_col(8, 0));
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 8, 0))
    });
    let y = px(lh * 8.5);
    simulate_multi_click(&mut *cx, point(x, y), 1);
    settle(cx);
    let sel_after_click = cx.update(|_, cx| ed.read(cx).selection().range());
    assert_eq!(
        sel_after_click,
        line8..line8,
        "前置：鼠标点击落点 = 行 8 行首"
    );

    type_query(&host, cx, "xy", &input);
    let (matches, cur, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
        )
    });
    assert_eq!(matches.len(), 3, "3 处 xy（行 0/5/10）");
    assert_eq!(
        cur,
        Some(matches[2].clone()),
        "鼠标点击更新锚点到行 8 → 命中行 10 匹配"
    );
    assert_eq!(sel, matches[2], "当前命中选中完整匹配");
    let _ = input;
}

// ---------------------------------------------------------------------------
// 2026-12-25 评审整改：P1-1 扫描在途 Enter/Shift+Enter 单步；P2-1 锚点过期；
// P2-2 跨文档缓存；P2-3 set_selection_range 统一收口；P1-2 软折长行 reveal 段映射。
// ---------------------------------------------------------------------------

/// P1-1 判别式（Enter·阶段 A 落地）：查询防抖起后台扫描但阶段 A 尚未落地时按 Enter
/// （pending_nav=Some(true)）→ A 落地入口见 pending_nav 须跳过 MoveAfter 选区，直接从
/// 原 selection 单步落锚后首个匹配 i（idx 0）。撤入口 pending_nav 分支 → 先选 i 再
/// pending_nav 从 i 步进到 i+1（cur/selection=matches[1]，status「2/200+」）→ 红。
#[gpui::test]
fn find_async_enter_pending_nav_lands_single_step_on_a(cx: &mut TestAppContext) {
    let rows = 120_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7); // 行 0 起每 7 行一处 test
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx)); // 起后台（MoveAfter，A 未落地）
    });
    // A 未落地前按 Enter：matches 尚空 → pending_nav=Some(true)。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));

    let be = cx.update(|_, app| app.background_executor().clone());
    let mut a_seen = false;
    for _ in 0..3000 {
        if cx.update(|_, cx| ed.read(cx).test_find_status()).ends_with("200+") {
            a_seen = true;
            break;
        }
        if !be.tick() {
            break;
        }
    }
    assert!(a_seen, "阶段 A 应落地「i/200+」");
    let (matches, cur, sel, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert!(matches.len() >= 2, "A 前缀应有 ≥2 匹配");
    assert_eq!(
        cur,
        Some(matches[0].clone()),
        "在途 Enter → 单步落锚后首个匹配 i（不得多走一格到 i+1）"
    );
    assert_eq!(sel, matches[0], "selection 选中 i 整匹配（非 i+1）");
    assert_eq!(status, "1/200+", "status 为 1/200+（撤修复为 2/200+）");
    let _ = input;
    drop(text);
}

/// P1-1 判别式（Prev·阶段 A 落地）：A 未落地时按 Shift+Enter（pending_nav=Some(false)）→
/// A 落地入口见 pending_nav 跳过 MoveAfter 选区，selection 保持原折叠光标（不选任意匹配，
/// 尤其不得选回匹配自身），current=None、status「?/200+」，pending_nav 留待 B 回绕。
/// 撤修复 → MoveAfter 先选中首个匹配（current=Some(0)/status「1/200+」/选回自身）→ 红。
#[gpui::test]
fn find_async_prev_pending_nav_does_not_select_match_on_a(cx: &mut TestAppContext) {
    let rows = 120_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7);
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);
    let input = open_find(&host, cx);
    let sel_before = cx.update(|_, cx| ed.read(cx).selection().range());
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));

    let be = cx.update(|_, app| app.background_executor().clone());
    let mut a_seen = false;
    for _ in 0..3000 {
        if cx.update(|_, cx| ed.read(cx).test_find_status()).ends_with("200+") {
            a_seen = true;
            break;
        }
        if !be.tick() {
            break;
        }
    }
    assert!(a_seen, "阶段 A 应落地「i/200+」");
    let (cur, sel, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(cur, None, "在途 Prev → A 不得先选中锚后匹配");
    assert_eq!(sel, sel_before, "selection 保持原折叠光标（不选回匹配自身）");
    assert_eq!(status, "?/200+", "status 为 ?/200+（撤修复为 1/200+）");
    let _ = input;
    drop(text);
}

/// P2-1 判别式·锚点防抖期过期：输入查询后（land_intent 快照旧锚=行 0）在防抖/扫描
/// 落地前显式移动光标（真实键盘 hook 更新 start_position 到行 12）→ 落地按**当前**
/// start_position 选行 15 匹配（idx 3），而非旧锚行 0 首匹配（idx 0）。撤「读当前
/// start_position」→ 落 idx 0 → 红。
#[gpui::test]
fn find_move_after_uses_latest_cursor_anchor_after_debounce_move(cx: &mut TestAppContext) {
    let rows = 30usize;
    let lines: Vec<String> = (0..rows)
        .map(|i| {
            if i % 5 == 0 {
                format!("line {i} needle value")
            } else {
                format!("line {i} plain value")
            }
        })
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);

    // 输入查询：换词 → find_begin_user_query 快照 MoveAfter 锚 = 当前 start_position（行 0）。
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("needle", window, scx));
    });
    settle(cx);
    // 防抖未到期/扫描未落地前显式下移 12 行（apply_move → sync_find_anchor_from_selection）。
    for _ in 0..12 {
        cx.update(|window, cx| {
            ed.update(cx, |e, ecx| e.test_arrow(false, 0, 1, window, ecx));
        });
    }
    settle(cx);
    let line12 = cx.update(|_, cx| ed.read(cx).offset_for_line_col(12, 0));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        Some(line12),
        "前置：显式键盘移动已把 start_position 更新到行 12"
    );
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    settle(cx);
    let (matches, cur, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
        )
    });
    assert_eq!(matches.len(), 6, "6 处 needle（行 0/5/10/15/20/25）");
    assert_eq!(
        cur,
        Some(matches[3].clone()),
        "落地按当前锚（行 12）→ 命中行 15 匹配 idx 3（撤修复落旧锚 idx 0）"
    );
    assert_eq!(sel, matches[3], "选中完整匹配");
    let _ = input;
}

/// P2-2 判别式·跨文档缓存：文档 A 搜索 foo（3 匹配）关条 → `set_text` 换文档 B（同 query、
/// 新 Buffer version 归零）重开查找 → 拒绝恢复 A 的 matches/current，重新扫描 B 得 1 匹配。
/// 撤 CachedFindResult.doc_id 校验 → restore_cached(0) 命中 A 的 3 匹配 → 红。
#[gpui::test]
fn find_cache_does_not_restore_across_document_swap(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo foo foo");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_matches()),
        vec![0..3, 4..7, 8..11],
        "前置：文档 A 缓存 3 匹配"
    );
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    // 换文档 B：新 Buffer id、version 归零、同 query「foo」只剩 1 匹配。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_text("foo bar")));
    settle(cx);
    let _ = open_find(&host, cx); // find.query 保留 "foo" → 重开即 scan_land
    settle(cx);
    let (matches, cur, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.test_find_status(),
        )
    });
    assert_eq!(
        matches,
        vec![0..3],
        "换文档 B 必须重新扫描得 1 匹配（不得恢复 A 的 3 匹配）"
    );
    assert_eq!(cur, Some(0..3), "current 为 B 文档当前匹配（非 A 下标）");
    assert_eq!(status, "1/1", "status 反映 B 文档重新扫描结果");
}

/// P2-3 判别式·set_selection_range 统一收口：侧栏搜索「先 set_caret_to(行首) 再
/// set_selection_range(匹配)」后，查找锚 = 最终选区 head（匹配尾=10），不是中间点
/// （行首 0）或匹配首 6。撤 set_selection_range 内 sync → 锚停在 set_caret_to 的 0 → 红。
#[gpui::test]
fn find_anchor_unified_from_set_selection_range_head(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha beta gamma");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let _input = open_find(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| {
            e.set_caret_to(0);
            e.set_selection_range(6..10, ecx);
        });
    });
    settle(cx);
    let (start_pos, sel) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_start_position(), e.selection().range())
    });
    assert_eq!(sel, 6..10, "前置：最终选区为 beta（6..10）");
    assert_eq!(
        start_pos,
        Some(10),
        "统一收口后查找锚 = selection.head（匹配尾 10），非旧行首 0 / 匹配首 6"
    );
}

/// P1-2 判别式·软折长行 reveal 按匹配实际段映射：
/// ① 匹配在长折行后段（视口外）→ 输入查询 reveal 后目标段可见（旧逻辑用行首段=0
///    视为已可见 no-op → 目标仍在视口外，红）；
/// ② 滚到目标段可见（行首段在视口上方）→ 再导航选中同一匹配，视口不得向上滚走
///    （旧逻辑用行首段 0 < cur_top 滚回顶部 → 红）。
#[gpui::test]
fn find_wrapped_long_line_reveal_uses_match_segment(cx: &mut TestAppContext) {
    // 单行 ≤ 16384B（非 Extreme 横向策略），后段放唯一 needle。
    let prefix = grow_long_line(13_000);
    let suffix = grow_long_line(1_200);
    let long = format!("{prefix} needle {suffix}");
    let text = format!("{long}\nshort");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    toggle_wrap_on(&host, cx);
    let needle_off = prefix.len() + 1;
    let (ranges, base, rows_visible) = cx.update(|window, cx| {
        let e = ed.read(cx);
        let ranges = e.test_wrap_ranges(window, 0);
        let base = e.test_wrap_segment_of_visual(0);
        let lh = e.test_metrics().1.max(1.);
        let view = e.test_viewport_h();
        let scrollbar = ui::scrollbar::scrollbar_width().as_f32();
        let rows_visible = ((view - scrollbar) / lh).floor().max(1.) as usize;
        (ranges, base, rows_visible)
    });
    let local_seg = ranges
        .iter()
        .position(|r| needle_off >= r.start && needle_off < r.end)
        .expect("needle 应落在某 wrap 段");
    let target_seg = base + local_seg;
    assert!(
        target_seg >= rows_visible + 2,
        "前置：目标段 {target_seg} 应在首屏可见行带（{rows_visible} 行）之外：ranges={}",
        ranges.len()
    );

    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    settle(cx);
    let (cur, (top_seg, _)) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.test_text_scroll_top())
    });
    assert_eq!(
        cur,
        Some(needle_off..needle_off + 6),
        "前置：查询命中后段 needle"
    );
    assert!(
        top_seg > 0 && top_seg <= target_seg && target_seg < top_seg + rows_visible,
        "① 视口外后段匹配应被 reveal 到可见：top_seg={top_seg} target={target_seg} rows={rows_visible}"
    );

    // ② 目标已可见、行首段在视口上方：清光标后 find_next 重新选中同一匹配，不得滚走。
    let scroll_before = top_seg;
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    let (cur2, scroll_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.test_text_scroll_top().0)
    });
    assert_eq!(cur2, Some(needle_off..needle_off + 6), "导航仍选中该匹配");
    assert_eq!(
        scroll_after, scroll_before,
        "② 可见目标不得被向上滚走（撤段映射修复滚回顶部 0 → 红）"
    );
}

/// 泵阶段 B 后台扫描直到精确 total 落地（逐 tick 驱动共享调度器，不持 App 借用）。
fn pump_find_phase_b_total(
    cx: &mut VisualTestContext,
    ed: &Entity<CodeEditor>,
) -> Option<usize> {
    for _ in 0..3000 {
        if let Some(total) = cx.update(|_, cx| ed.read(cx).test_find_total()) {
            return Some(total);
        }
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    None
}

/// 判别式·阶段 A 前缀已落地且选区在前缀末之后时按 Prev：
/// ① 不得直接 `prev_before` 错误回跳前缀末匹配，须挂 pending_nav 等 B（selection 保持、
///    current=None、status 仍 ?/200+；撤安全门 → cur=前缀末/status 200/200+ 红）；
/// ② B 完整落地必须从**原 selection** 解出光标前最近匹配，不得被旧 pending_land=MoveAfter
///    覆盖成锚后下一匹配（撤 pending_land 清理 → 落锚后匹配 red）。
#[gpui::test]
fn find_async_partial_prev_after_prefix_waits_b_and_ignores_stale_pending_land(
    cx: &mut TestAppContext,
) {
    let rows = 160_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7); // 每 7 行一处 test；前 200 个仅在行 0..1393
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);

    // 光标放中部（行 100000，远在前 200 命中之后）→ A 无锚后候选、挂旧 pending_land=MoveAfter。
    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(100_000, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(99_999);
        });
    });
    settle(cx);
    let sel_before = cx.update(|_, cx| ed.read(cx).selection().range());
    let input = open_find(&host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    let cap = crate::editor::find::FIND_MATCH_CAP;
    let pending_status = format!("?/{cap}+");
    assert!(
        tick_until_status(cx, &ed, &pending_status, 3000),
        "阶段 A 应落地前缀并挂起锚后待 B（status ?/200+）"
    );
    let (matches_a, sel_a, cur_a, status_a) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.selection().range(),
            e.test_find_current_range(),
            e.test_find_status(),
        )
    });
    assert_eq!(matches_a.len(), cap, "前置：阶段 A 匹配表为前 200 前缀");
    assert_eq!(cur_a, None, "前置：A 无锚后候选 → current=None");
    assert_eq!(sel_a, sel_before, "前置：A 不移动 selection");
    assert_eq!(status_a, pending_status, "前置：A 显示 ?/200+");
    assert!(
        sel_a.start > matches_a.last().unwrap().end,
        "前置：选区起点应在前缀末匹配之后（旧行为会错误回跳前缀末）"
    );

    // B 仍在途时按 Prev：安全门应挂起 pending_nav（不选前缀末），并清旧 pending_land。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let (cur_mid, sel_mid, status_mid) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(cur_mid, None, "Partial Prev 不得选中前缀末匹配（错误远跳）");
    assert_eq!(sel_mid, sel_before, "selection 应保持原位等待 B");
    assert_eq!(status_mid, pending_status, "挂起 pending_nav 后仍显示 ?/200+");

    // 泵阶段 B 完整落地：从原 selection 解出光标前最近匹配，不得被旧 pending_land 覆盖。
    let total = pump_find_phase_b_total(cx, &ed).expect("阶段 B 应落地精确 total");
    assert!(total > cap, "大档 total 应远大于前缀 cap");
    let (matches, cur_b, sel_b, status_b) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    let expect_idx = matches
        .partition_point(|m| m.end <= sel_before.start)
        .checked_sub(1)
        .expect("原 selection 之前应有匹配");
    assert!(expect_idx > 0 && expect_idx + 1 < matches.len(), "期望匹配应为中间项");
    assert_eq!(
        cur_b,
        Some(matches[expect_idx].clone()),
        "B 落地应从原 selection 解出光标前最近匹配"
    );
    assert_eq!(sel_b, matches[expect_idx], "B 选中光标前最近匹配（非前缀末/锚后）");
    assert_eq!(
        status_b,
        format!("{}/{}", expect_idx + 1, total),
        "B 后 status 为绝对序号/精确 total"
    );
    let _ = input;
    drop(text);
}

/// 判别式·阶段 A 前缀覆盖范围内 Prev 成功时清掉滞留的旧 pending_land：
/// A 落地挂 pending_land=MoveAfter 后显式把光标移进前缀（旧 pending_land 仍滞留）→
/// Prev 安全单步选光标前匹配并清 pending_land → B 落地保持该匹配，不得用旧 MoveAfter
/// 按新锚选锚后下一匹配覆盖（撤 pending_land 清理 → B 后 current/selection 变锚后匹配 red）。
#[gpui::test]
fn find_async_partial_prev_clears_stale_pending_land_on_success(cx: &mut TestAppContext) {
    let rows = 160_000usize;
    assert!(
        rows > config::limits::FIND_ASYNC_MAX_LINES,
        "必须超过大档门限（走后台两阶段）"
    );
    let text = big_doc_text(rows, 7);
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = ed_of(&host, cx);

    let anchor = cx.update(|_, cx| ed.read(cx).offset_for_line_col(100_000, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.set_caret_to(anchor);
            e.scroll_to_line(99_999);
        });
    });
    settle(cx);
    let input = open_find(&host, cx);
    cx.update(|window, cx| {
        input.update(cx, |s, scx| s.set_value("test", window, scx));
    });
    settle(cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });

    let cap = crate::editor::find::FIND_MATCH_CAP;
    let pending_status = format!("?/{cap}+");
    assert!(
        tick_until_status(cx, &ed, &pending_status, 3000),
        "阶段 A 应落地前缀并挂起旧 pending_land=MoveAfter"
    );

    // 显式把光标移进前缀覆盖范围（行 700 行首）；旧 pending_land 仍滞留。
    let caret_inside = cx.update(|_, cx| ed.read(cx).offset_for_line_col(700, 0));
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(caret_inside)));
    let (matches_a, sel_inside) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_matches(), e.selection().range())
    });
    assert_eq!(matches_a.len(), cap, "前置：阶段 A 前缀 200");
    assert_eq!(sel_inside, caret_inside..caret_inside, "前置：光标在行 700 行首");
    assert!(
        sel_inside.start <= matches_a.last().unwrap().end,
        "前置：选区在前缀覆盖范围内（Prev 安全单步）"
    );

    // 按 Prev：安全单步选中光标前匹配（行 693）并清旧 pending_land。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let expect_idx = matches_a
        .partition_point(|m| m.end <= caret_inside)
        .checked_sub(1)
        .expect("前缀内光标前应有匹配");
    let (cur_mid, sel_mid) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.selection().range())
    });
    assert_eq!(
        cur_mid,
        Some(matches_a[expect_idx].clone()),
        "前缀内 Prev 安全单步选中光标前最近匹配"
    );
    assert_eq!(sel_mid, matches_a[expect_idx], "selection 选中上一匹配");

    // 泵阶段 B 完整落地：旧 pending_land 已清 → 保持 Prev 结果，不得用 MoveAfter 覆盖。
    let total = pump_find_phase_b_total(cx, &ed).expect("阶段 B 应落地精确 total");
    assert!(total > cap);
    let (matches, cur_after, sel_after, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_find_matches(),
            e.test_find_current_range(),
            e.selection().range(),
            e.test_find_status(),
        )
    });
    assert_eq!(
        cur_after,
        Some(matches[expect_idx].clone()),
        "B 落地不得用旧 pending_land MoveAfter 覆盖 Prev 结果（应保持 idx {expect_idx}，非锚后匹配）"
    );
    assert_eq!(
        sel_after, matches[expect_idx],
        "B 后 selection 保持 Prev 选中的上一匹配"
    );
    assert_eq!(
        status,
        format!("{}/{}", expect_idx + 1, total),
        "B 后 status 保持 Prev 序号并升级精确 total"
    );
    let _ = input;
    drop(text);
}

// ---------------------------------------------------------------------------
// S1：Ctrl+F 折叠/已开保留展开；Ctrl+H 展开/焦点矩阵/选区 seed/只读语义
// ---------------------------------------------------------------------------

/// Ctrl+F 首开折叠；重复 Ctrl+F 不改锚/保持折叠；已开 Ctrl+H 展开且切 replace；
/// 已开 Ctrl+F 保留展开态并聚焦 find；关闭复位折叠、重开 Ctrl+F 仍折叠。
#[gpui::test]
fn find_ctrl_f_reveal_lifecycle_and_open_keeps_reveal(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha beta alpha\nbeta");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);

    let find_input = open_find(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "Ctrl+F 首次打开替换行折叠"
    );
    let anchor0 = cx.update(|_, cx| ed.read(cx).test_find_start_position());
    // 重复 Ctrl+F：不改 start_position、保持折叠、聚焦 find。
    let _ = open_find(&host, cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        anchor0,
        "重复 Ctrl+F 不改 start_position"
    );
    assert!(!cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(input_has_focus(&find_input, cx), "重复 Ctrl+F 聚焦 find");

    // 已开 Ctrl+H（find 聚焦）→ 展开 + 切 replace + 不重锚/不改查询。
    let (_, replace_input) = open_find_replace(&host, cx);
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(
        input_has_focus(&replace_input, cx),
        "find 聚焦 Ctrl+H → replace 聚焦"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        anchor0,
        "已开 Ctrl+H 不重锚"
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().4), "");

    // 展开态下重复 Ctrl+F：无论焦点在哪都聚焦 find，且保留展开态。
    let _ = open_find(&host, cx);
    assert!(input_has_focus(&find_input, cx), "Ctrl+F 聚焦 find");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "已开 Ctrl+F 保留当前展开态"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        anchor0,
        "已开 Ctrl+F 不改 start_position"
    );

    // 关闭复位折叠；重开 Ctrl+F 保持折叠。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "关闭复位折叠"
    );
    let _ = open_find(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "关闭后 Ctrl+F 重开复位折叠"
    );
}

/// 关闭态 Ctrl+H：无选区 → 展开替换行 + 聚焦 find；有旧 query 无选区仍聚焦 find
/// 且旧 query 按 Inspect 重扫落地。
#[gpui::test]
fn find_ctrl_h_closed_no_selection_reveals_and_focuses_find(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha beta alpha\ngamma alpha");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);

    let (find_input, replace_input) = open_find_replace(&host, cx);
    let (open_state, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(open_state, "关闭态 Ctrl+H 应打开 find 条");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "关闭态 Ctrl+H 非只读强制展开"
    );
    assert!(q.is_empty() && n == 0, "无查询/无选区保持空");
    assert!(input_has_focus(&find_input, cx), "无选区 Ctrl+H 聚焦 find");
    assert!(!input_has_focus(&replace_input, cx), "无选区不聚焦 replace");

    // 用旧查询（关闭后仍保留）+ 无选区 → Ctrl+H 回显并扫描，但焦点仍 find。
    type_query(&host, cx, "alpha", &find_input);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);
    let (find_input2, replace_input2) = open_find_replace(&host, cx);
    let (open_state, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(open_state && vis, "旧查询打开应可见");
    assert_eq!(q, "alpha", "旧查询回显");
    assert_eq!(n, 3, "旧查询 Inspect 重扫落地 3 匹配");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "Ctrl+H 仍展开"
    );
    assert!(
        input_has_focus(&find_input2, cx),
        "有旧 query 无选区仍聚焦 find"
    );
    assert!(!input_has_focus(&replace_input2, cx));
}

/// 关闭态 Ctrl+H + 单行选区：seed 查询并 Inspect 落地 matches，焦点 replace，
/// 保留原选区/不滚动/start_position = 打开时值。
#[gpui::test]
fn find_ctrl_h_closed_single_line_selection_seeds_and_focuses_replace(cx: &mut TestAppContext) {
    let rows = 120usize;
    let lines: Vec<String> = (0..rows).map(|i| format!("line {i} value")).collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);

    let line = 50usize;
    let col = lines[line].find("value").expect("夹具含 value");
    let sel_start = cx.update(|_, cx| ed.read(cx).offset_for_line_col(line, col));
    let sel_end = sel_start + "value".len();
    cx.update(|_, cx| ed.update(cx, |e, _| e.scroll_to_line(40)));
    settle(cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(sel_start..sel_end, ecx));
    });
    settle(cx);
    let (sel_before, scroll_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.selection().range(), e.test_text_scroll_top())
    });
    assert_eq!(sel_before, sel_start..sel_end, "前置：单行选区覆盖 value");

    let (find_input, replace_input) = open_find_replace(&host, cx);
    let (open_state, vis, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(open_state && vis, "Ctrl+H 打开并展示匹配");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "Ctrl+H 展开替换行"
    );
    assert_eq!(q, "value", "选区 seed 为查询词");
    assert_eq!(n, rows, "seed 后 matches 真正落地（每行一个 value）");
    let shown = cx.update(|_, cx| find_input.read(cx).value().to_string());
    assert_eq!(shown, "value", "查找输入框回显 seed");
    assert!(input_has_focus(&replace_input, cx), "seed 后聚焦 replace");
    assert!(!input_has_focus(&find_input, cx));
    let (sel_after, scroll_after, anchor_after, cur_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_start_position(),
            e.test_find_current_range(),
        )
    });
    assert_eq!(sel_after, sel_before, "seed 后保留原选区");
    assert_eq!(scroll_after, scroll_before, "seed 后不滚动");
    assert_eq!(
        anchor_after,
        Some(sel_end),
        "start_position = 打开时值（selection.head）"
    );
    assert_eq!(
        cur_after,
        Some(sel_start..sel_end),
        "Inspect current = 与选区相交匹配"
    );
    // UI bounds 证据：Ctrl+H 展开后替换行/输入可见且焦点 replace 输入不被裁（host 在
    // wrapper 内、高 24）；折叠箭头存在。
    let card = cx.debug_bounds("find-bar").expect("find 卡片应渲染");
    let row2 = cx
        .debug_bounds("find-replace-row")
        .expect("Ctrl+H seed 后替换行应有 bounds");
    assert_inside(&row2, &card, "seed 后替换行");
    assert!(
        cx.debug_bounds("find-toggle-replace-btn").is_some(),
        "seed 后折叠箭头应渲染"
    );
    let find_wrap = cx
        .debug_bounds("find-bar-input-wrap")
        .expect("find 输入 wrapper 应渲染");
    let find_host = cx
        .debug_bounds("find-bar-input-host")
        .expect("find 输入 host 应渲染");
    assert_input_host_fits(&find_host, &find_wrap, "seed 后 find input");
    let replace_wrap = cx
        .debug_bounds("find-replace-input-wrap")
        .expect("replace 输入 wrapper 应渲染");
    let replace_host = cx
        .debug_bounds("find-replace-input-host")
        .expect("replace 输入 host 应渲染");
    assert_input_host_fits(&replace_host, &replace_wrap, "seed 后 replace input");
    assert_inside(&replace_wrap, &card, "seed 后 replace wrapper");
}

/// 已开 Ctrl+H 焦点切换（find↔replace）；编辑器聚焦 + 单行选区 → seed+replace，
/// 保留选区/滚动/锚（不重锚）。
#[gpui::test]
fn find_ctrl_h_repeat_toggles_focus_and_editor_selection_seeds(cx: &mut TestAppContext) {
    let text = "alpha beta alpha\ngamma beta\nalpha beta";
    let (host, cx) = open(cx, text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_caret_to(0)));
    settle(cx);

    let find_input = open_find(&host, cx);
    let anchor0 = cx.update(|_, cx| ed.read(cx).test_find_start_position());
    assert_eq!(anchor0, Some(0), "前置：打开锚在光标 0");

    // find 聚焦 → replace；不重锚/不扫/不改 query。
    let (_, replace_input) = open_find_replace(&host, cx);
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(input_has_focus(&replace_input, cx));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        anchor0
    );

    // replace 聚焦 → find（展开态保持 true）。
    let _ = open_find_replace(&host, cx);
    assert!(
        input_has_focus(&find_input, cx),
        "replace 聚焦 Ctrl+H → find 聚焦"
    );
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        anchor0
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().4), "");

    // 编辑器聚焦 + 单行选区 → seed+replace，保留选区/滚动/锚。
    focus(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(6..10, ecx));
    });
    settle(cx);
    let (sel_before, scroll_before, anchor_before) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_start_position(),
        )
    });
    assert_eq!(sel_before, 6..10, "前置：选区 = 首行 beta");
    assert_eq!(
        anchor_before,
        Some(10),
        "前置：显式选区变化同步锚 = head 10"
    );
    let (_, replace_input2) = open_find_replace(&host, cx);
    let (_, _, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, "beta", "编辑器聚焦选区 Ctrl+H seed");
    assert_eq!(n, 3, "beta 出现 3 处");
    assert_eq!(
        cur,
        Some(0),
        "Inspect current = 与选区相交的首个匹配（idx 0）"
    );
    assert!(input_has_focus(&replace_input2, cx), "seed 后聚焦 replace");
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    let (sel_after, scroll_after, anchor_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.selection().range(),
            e.test_text_scroll_top(),
            e.test_find_start_position(),
        )
    });
    assert_eq!(sel_after, sel_before, "已开 seed 保留选区");
    assert_eq!(scroll_after, scroll_before, "已开 seed 不滚动");
    assert_eq!(
        anchor_after, anchor_before,
        "已开 seed 不重锚 start_position"
    );

    // 再 Ctrl+H（replace 聚焦）→ find，保持 query/matches/选区/锚。
    let _ = open_find_replace(&host, cx);
    assert!(input_has_focus(&find_input, cx));
    let (_, _, n2, _, q2) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!((q2.as_str(), n2), ("beta", 3), "焦点切换不重扫/不改 query");
    let (sel_final, anchor_final) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.selection().range(), e.test_find_start_position())
    });
    assert_eq!(sel_final, sel_before);
    assert_eq!(anchor_final, anchor_before);
}

/// 多行/空选区不 seed（关闭态与已开态均验证）；不 seed 时聚焦 find。
#[gpui::test]
fn find_ctrl_h_does_not_seed_multiline_or_empty_selection(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha\nbeta\ngamma\nalpha");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(0..10, ecx));
    });
    settle(cx);
    let sel_before = cx.update(|_, cx| ed.read(cx).selection().range());
    assert_eq!(sel_before, 0..10, "前置：选区跨行 0..10");
    let (find_input, replace_input) = open_find_replace(&host, cx);
    let (_, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(q.is_empty() && n == 0, "多行选区不 seed");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "Ctrl+H 仍展开"
    );
    assert!(
        input_has_focus(&find_input, cx),
        "多行选区不 seed → 聚焦 find"
    );
    assert!(!input_has_focus(&replace_input, cx));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        sel_before
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_start_position()),
        Some(10),
        "打开锚点仍取 selection.head"
    );

    // 关闭重开、写旧 query、编辑器聚焦多行选区 → 已开 Ctrl+H 也不 seed、不改 query。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "alpha", &input);
    focus(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(0..10, ecx));
    });
    settle(cx);
    let q_before = cx.update(|_, cx| ed.read(cx).test_find_state().4);
    let matches_before = cx.update(|_, cx| ed.read(cx).test_find_matches());
    let (_, replace_input2) = open_find_replace(&host, cx);
    let (_, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert_eq!(q, q_before, "已开多行选区不 seed（query 不变）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_matches()),
        matches_before,
        "已开多行选区不 seed（matches 不变）"
    );
    assert_eq!(n, matches_before.len());
    assert!(input_has_focus(&find_input, cx), "已开无 seed → 聚焦 find");
    assert!(!input_has_focus(&replace_input2, cx));
}

/// 只读 Ctrl+H：关闭态只打开折叠 find（聚焦 find）；已开折叠态不展开；已展开旧态
/// 保持展开（现有禁用逻辑）；全程不 seed。
#[gpui::test]
fn find_ctrl_h_readonly_does_not_reveal_or_seed(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "alpha beta alpha\ngamma beta");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| {
            e.set_selection_range(6..10, ecx);
            e.set_readonly(true);
        });
    });
    settle(cx);
    let sel_before = cx.update(|_, cx| ed.read(cx).selection().range());

    let (find_input, replace_input) = open_find_replace(&host, cx);
    let (open_state, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(open_state, "只读 Ctrl+H 仍打开 find");
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "只读 Ctrl+H 不展开替换行"
    );
    assert!(q.is_empty() && n == 0, "只读不 seed 查询");
    assert!(input_has_focus(&find_input, cx), "只读聚焦 find");
    assert!(!input_has_focus(&replace_input, cx));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        sel_before
    );

    // 关闭后只读 Ctrl+F 折叠打开；已开只读 Ctrl+H 仍不展开/不 seed。
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let _ = open_find(&host, cx);
    let _ = open_find_replace(&host, cx);
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "已开折叠态只读 Ctrl+H 不展开"
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().4), "");
    assert!(input_has_focus(&find_input, cx));

    // 非只读已展开旧态 → 置只读 → Ctrl+H 不折叠旧态、不改查询、不 seed。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_readonly(false)));
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    let _ = open_find(&host, cx);
    let _ = open_find_replace(&host, cx);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "前置：非只读已展开"
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_readonly(true)));
    let q_before = cx.update(|_, cx| ed.read(cx).test_find_state().4);
    let _ = open_find_replace(&host, cx);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()),
        "只读已展开旧态保持展开（不折叠）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_state().4),
        q_before,
        "只读已展开态不 seed/不改 query"
    );
    assert!(input_has_focus(&find_input, cx), "只读 Ctrl+H 聚焦 find");
}

/// 正则开时选区 seed 按字面转义（避免 `(`/`)` 当正则炸掉/误命中），seed 后 matches 正确。
#[gpui::test]
fn find_ctrl_h_seed_escapes_regex_when_regex_enabled(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo(bar) foo(bar) foobar");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    assert!(
        cx.update(|_, cx| ed.read(cx).test_find_regex()),
        "前置：正则开"
    );
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    // 选区 = 首处字面 "foo(bar)"（8 字节，单行）。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.set_selection_range(0..8, ecx));
    });
    settle(cx);
    let sel_before = cx.update(|_, cx| ed.read(cx).selection().range());
    let (find_input, replace_input) = open_find_replace(&host, cx);
    let (_, _, n, _, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(cx.update(|_, cx| ed.read(cx).test_find_regex()), "正则仍开");
    assert_eq!(q, r"foo\(bar\)", "正则开时 seed 按字面转义");
    assert_eq!(n, 2, "转义后命中两处字面 foo(bar)");
    let matches = cx.update(|_, cx| ed.read(cx).test_find_matches());
    assert_eq!(matches, vec![0..8, 9..17], "不误命中 foobar");
    assert_eq!(
        cx.update(|_, cx| find_input.read(cx).value().to_string()),
        r"foo\(bar\)",
        "查找输入框回显转义后 seed"
    );
    assert!(cx.update(|_, cx| ed.read(cx).test_find_replace_revealed()));
    assert!(input_has_focus(&replace_input, cx), "seed 聚焦 replace");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).selection().range()),
        sel_before
    );
    let _ = input;
}
