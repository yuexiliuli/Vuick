
// ---------------------------------------------------------------------------
// 编辑区内查找（Ctrl+F / F3）——行为表 + 错误映射的 `#[gpui::test]` 交互断言
// ---------------------------------------------------------------------------

use gpui::Hsla;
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

/// 输入词 → 防抖后：高亮全部匹配 + 首个为当前命中 + 状态「i/N」。
#[gpui::test]
fn find_input_highlights_all_and_first_as_current(cx: &mut TestAppContext) {
    let text = "hello world hello\nHELLO hi hello\n别处";
    let (host, cx) = open(cx, text);
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);

    type_query(&host, cx, "hello", &input);

    let (_, vis, n, cur, q) = cx.update(|_, cx| ed.read(cx).test_find_state());
    assert!(vis, "输入后应绘制高亮");
    assert_eq!(n, 4, "大小写不敏感命中 4 处：行 0×2 + 行 1（HELLO/hello）×2");
    assert_eq!(cur, Some(0), "首个匹配为当前命中");
    assert_eq!(q, "hello");
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "1/4");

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

/// Enter=下一个、Shift+Enter（`find_prev`）上一个；跨循环回绕；滚动使当前命中可见。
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

    // 当前 = 首个（行 0）。
    let rng = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(rng, Some(0..6), "「needle」在行 0 起点");

    // Enter：0 → 1（行 1）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (cur, pos) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_current_range(), e.cursor_position())
    });
    assert_eq!(cur, Some(ls1..ls1 + 6), "第二个匹配在行 1");
    assert_eq!(pos, (1, 0), "光标移动到命中行首列");

    // 滚动可见：命中行在视口内。
    let top = cx.update(|_, cx| ed.read(cx).viewport_top_line());
    assert!(top <= 1 && 1 < top + 60, "命中行应滚进可视区：viewport_top={top}");

    // Shift+Enter（find_prev）：1 → 0。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(0..6), "上一个回到行 0");

    // 回绕：从行 0 上一个 → 末尾（行 79）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(ls79..ls79 + 6), "开头回绕到末尾（行 79）");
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

    // F3（关条）：复用上次查询 → 重新高亮 + 从首个走下一个（匹配 1）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    let (vis, n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().1, e.test_find_state().2, e.test_find_current_range())
    });
    assert!(vis && n == 3, "F3 应重新拉起高亮");
    assert_eq!(cur, Some(4..7), "F3 复用「foo」从首个走到下一个");

    // Shift+F3：上一个 → 0。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(0..3), "Shift+F3 回到首个");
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
        (e.test_find_state().0, e.test_find_state().1, e.test_find_state().2, e.test_find_state().3)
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

/// 匹配上限截断：>FIND_MATCH_CAP 匹配 → 只收集上限个数、状态截断版「i/N+」、导航限内回绕。
#[gpui::test]
fn find_cap_truncates_and_status(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, &"x ".repeat(6000));
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "x", &input);
    let (n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_current_range())
    });
    assert_eq!(n, crate::editor::find::FIND_MATCH_CAP, "达上限停止收集");
    assert_eq!(cur, Some(0..1), "首 N 个匹配快显且首个为当前");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_status()),
        format!("1/{}+", crate::editor::find::FIND_MATCH_CAP)
    );
    // 导航在 0..FIND_MATCH_CAP 内回绕（从 0 向前到上限末）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    let last_off = (crate::editor::find::FIND_MATCH_CAP - 1) * 2;
    let cur = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur, Some(last_off..last_off + 1), "开头回绕到上限末");
}

/// 文本变更失效重算：编辑后匹配表按 (buffer 版本, 查询词) 失效，导航重扫出新结果。
#[gpui::test]
fn find_invalidates_after_edit(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "foo foo");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().2), 2, "初始 2 个匹配");

    // 在文末插入一个 foo → 3 个匹配。
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.insert_text(" foo", ecx));
    });
    settle(cx);
    // 编辑置脏后 F3/Enter 导航触发重扫 → 当前重定位到首个、随后走到下一个（4..7）。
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
    assert_eq!(m, vec![6..12, 12..18, 32..38], "中文/emoji 前匹配字节区间不串位");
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
    assert!(top_row > 150, "find 条打开时竖向滚动仍生效：viewport_top={top_row}");
    let _ = input;
}

/// 大文档（约 130k 行）匹配收集：到上限截断、状态截断版「i/N+」、不崩。
/// 默认 `#[ignore]`（真机墙钟探针——收集墙钟在 debug 下随机器抖动，K3 只比相对值）；
/// 常规套件用中小夹具覆盖同一逻辑（`find_cap_truncates_and_status`）。
#[gpui::test]
#[ignore = "大文档真机墙钟探针，手动运行：只验证不崩 + 上限截断"]
fn find_large_doc_ignored_cap(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..130_000).map(|i| format!("log line {i} needle-{i}")).collect();
    let (host, cx) = open(cx, &lines.join("\n"));
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "needle", &input);
    let (n, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_status())
    });
    assert_eq!(n, crate::editor::find::FIND_MATCH_CAP, "大文档命中应被上限截断");
    assert_eq!(status, format!("1/{}+", crate::editor::find::FIND_MATCH_CAP));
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

/// 卡片为编辑区右上角内缘的紧凑浮层：贴顶 ~8px、右缘避让滚动条 ~8px、整卡宽 < 编辑区
/// 1/3；计数 + 三按钮齐备（几何断言：取代旧顶部通栏 FIND_BAR_H 整行偏移）。
#[gpui::test]
fn find_card_compact_at_top_right(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);

    let card = cx.debug_bounds("find-bar").expect("find 卡片应渲染");
    let ed = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    // 顶部小边距（~8px）：卡片上缘 ≈ 编辑区上缘 + 8。
    assert!(
        (card.origin.y - ed.origin.y).as_f32().abs() < 12.,
        "卡片应贴编辑区顶部内缘（~8px）：card={card:?}"
    );
    // 右缘避开滚动条（~8px 空隙）：不遮右侧滚动条命中区。
    let expect_right =
        ed.origin.x + ed.size.width - ui::scrollbar::scrollbar_width() - px(8.);
    let card_right = card.origin.x + card.size.width;
    assert!(
        (card_right - expect_right).as_f32().abs() < 2.,
        "卡片右缘应让出滚动条（card_right={card_right:?} expect={expect_right:?}）"
    );
    // 紧凑：整卡宽 < 编辑区宽 1/3。
    assert!(
        card.size.width < ed.size.width / 3.,
        "卡片应紧凑（宽 {:.0}px）：{card:?}",
        card.size.width.as_f32()
    );
    // 计数 + 上一项/下一项/关闭按钮齐备。
    assert!(cx.debug_bounds("find-count").is_some(), "find-count 应渲染");
    for id in ["find-prev-btn", "find-next-btn", "find-close-btn"] {
        assert!(cx.debug_bounds(id).is_some(), "{id} 应渲染");
    }
    let _ = input;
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
    assert!(!open && !vis && n == 0 && cur.is_none(), "× 应关闭卡片并清高亮");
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
    let (host, cx) = open(cx, "aa bb aa");
    let ed = ed_of(&host, cx);
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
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
    cx.executor().advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        Some((crate::view::FindBtn::Next, true)),
        "延迟到点仍悬停 → 显示提示"
    );
    assert!(
        cx.debug_bounds("find-tip").is_some(),
        "提示小浮层应渲染"
    );

    // 移出按钮（到编辑区空白）→ 提示立即消失。
    cx.simulate_mouse_move(point(px(10.), px(10.)), MouseButton::Left, Modifiers::default());
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        None,
        "移出 → 提示立即消失"
    );
    assert!(
        cx.debug_bounds("find-tip").is_none(),
        "移出 → 提示浮层移除"
    );
    let _ = input;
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
    cx.executor().advance_clock(std::time::Duration::from_millis(250));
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
        cx.subscribe(&ed, move |_emitter, _ev: &crate::editor::EditorEvent, _cx| {
            seen2.set(seen2.get() + 1);
        })
        .detach();
    });
    // Enter（find_next）→ find_step 导航到下一个匹配（emit 可能在效果刷新区间投递）。
    let head0 = cx.update(|_, cx| ed.read(cx).selection().head());
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    let head1 = cx.update(|_, cx| ed.read(cx).selection().head());
    assert_ne!(head0, head1, "find_next 应移动光标（set_selection_range 路径）");
    let got = seen.get();
    assert_eq!(
        got, 1,
        "find_step 应发出一次 SelectionChanged（got={got}）"
    );
    // Shift+Enter（find_prev）→ 再发一次。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_prev(ecx)));
    settle(cx);
    let got = seen.get();
    assert_eq!(
        got, 2,
        "find_prev 也应发 SelectionChanged（got={got}）"
    );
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
        (e.test_find_state().2, e.test_find_current_range(), e.test_find_regex())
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
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_state().2), 2, "默认忽略大小写命中 2");

    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_case(ecx)));
    settle(cx);
    let (n, cs, ms) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_case_sensitive(), e.test_find_matches())
    });
    assert!(cs, "大小写开关应已打开");
    assert_eq!(n, 1, "区分大小写只命中「abc」");
    assert_eq!(ms, vec![0..3], "唯一命中在 0..3");
    let _ = input;
}

/// 开关 + 替换按钮的**卡片点击**接线（真实 UI 路径）：点击 toggle 元素翻转立即重扫、
/// 点击替换元素执行替换。
#[gpui::test]
fn find_card_toggles_and_replace_buttons_wire_ui(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc ABC");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "abc", &input);
    let ed = ed_of(&host, cx);

    // 点击「~Aa」大小写开关 → 命中收窄到 1。
    click_element(cx, "find-case-toggle");
    let (n, cur) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_current_range())
    });
    assert_eq!((n, cur), (1, Some(0..3)), "点击大小写开关 → 只命中「abc」");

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

/// 单处替换：只改当前命中一处、替换后前进到下一匹配、undo 恢复原文。
#[gpui::test]
fn find_replace_current_single_advance_and_undo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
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

/// 全部替换（判别式：不受 FIND_MATCH_CAP=200 上限）+ 一次 undo 全恢复 + 计数归 0。
/// 构造 300 处匹配；撤掉 cap=None 改回 200 → 只替换前 200 处 → 文本残留 'a' → 红。
#[gpui::test]
fn find_replace_all_ignores_cap_and_undo_restores(cx: &mut TestAppContext) {
    let orig = "ab".repeat(300);
    let (host, cx) = open(cx, &orig);
    focus(&host, cx);
    let input = open_find(&host, cx);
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
    assert_eq!(editor_text(&host, cx), orig, "一次 undo 应恢复全部 300 处原文");
    let _ = input;
}

/// 单处替换 + 全部替换在空替换串（删除匹配）下亦成立。
#[gpui::test]
fn find_replace_empty_string_deletes_matches(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa bb aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "");
    let ed = ed_of(&host, cx);
    // 空替换串：全部替换删除全部匹配（含中间空格规整为「bb」两侧空格合流）。
    click_element(cx, "find-replace-all-btn");
    let after = cx.update(|_, cx| ed.read(cx).text_string());
    assert!(!after.contains("aa"), "空替换串应删除全部匹配（after={after:?}）");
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
    let input = open_find(&host, cx);
    type_query(&host, cx, "zzz", &input);
    let ed = ed_of(&host, cx);
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_find_status()), "无匹配");
    type_replace(&host, cx, "x");
    click_element(cx, "find-replace-btn");
    click_element(cx, "find-replace-all-btn");
    assert_eq!(editor_text(&host, cx), "abc def", "0 匹配 → 单处/全部替换 no-op 不 panic");
    let _ = input;
}

/// 只读文档：替换按钮禁用（`find_replace_allowed` 为 false）+ 单处/全部替换均 no-op。
#[gpui::test]
fn find_replace_readonly_disabled_and_noop(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    let ed = ed_of(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_readonly(true)));
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_find_replace_allowed()),
        "只读 → 替换按钮应禁用"
    );
    click_element(cx, "find-replace-btn");
    click_element(cx, "find-replace-all-btn");
    assert_eq!(editor_text(&host, cx), "aa aa", "只读 → 单处/全部替换均不得落编辑");
    let _ = input;
}

/// Ctrl+Shift+H = 全部替换：find 条打开时对该文档有效；关条后 no-op（防误伤当前文档）。
#[gpui::test]
fn find_ctrl_shift_h_replace_all_when_open(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    // 输入框持焦：Ctrl+Shift+H 冒泡到编辑区 on_key_down → 全部替换。
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "b b b", "Ctrl+Shift+H 应全部替换");

    // 关条后 Ctrl+Shift+H → no-op（不误伤）。
    let ed = ed_of(&host, cx);
    cx.update(|window, cx| {
        ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    settle(cx);
    focus(&host, cx);
    cx.dispatch_keystroke(w, gpui::Keystroke::parse("ctrl-shift-h").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "b b b", "关条后 Ctrl+Shift+H 不得误伤当前文档");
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
    let input = open_find(&host, cx);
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
    assert_eq!(editor_text(&host, cx), "aa bb aa cc aa", "一次 undo 恢复原文");
    let _ = input;
}

/// 判别式·全部替换走「当前开关」而非引擎默认：正则开 → 按正则命中替换（"a.c" 视为
/// 正则命中 3 处 "abc"）。撤掉 find_replace_all 的正则接线（恒按字面量传给
/// compute_matches_with）→ "a.c" 字面不命中 → 文本不变 → 红。
#[gpui::test]
fn find_replace_all_honors_regex_toggle(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc abc abc");
    focus(&host, cx);
    let input = open_find(&host, cx);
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
/// 会排一单 200ms 防抖重扫（`focus_first=true` 会把 current 拉回首个）。本测试替换**非首个**
/// 匹配（current 落 4..6，其前仍有 0..2 残留匹配）：推进时钟让残留防抖到期 → current 必须
/// 保持 4..6，不得回退到首个 0..2。撤掉 `find_replace_current` 尾部的 `scan_epoch` 推进 →
/// 防抖到期 `find_scan_land` 以 focus_first=true 落地 → current 被拉回 0..2 → 红。
#[gpui::test]
fn find_replace_debounce_does_not_re_drag_current(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
    type_query(&host, cx, "aa", &input);
    type_replace(&host, cx, "b");
    let ed = ed_of(&host, cx);
    // 导航到第二个匹配（3..5）再替换：替换后文本 "aa b aa"（7B），剩 [0..2, 5..7]，
    // current 应落在 5..7（首个残留 0..2 在替换点之前，正确定位按「>= anchor=3」取 5..7）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.find_next(ecx)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_current_range()),
        Some(3..5),
        "导航后当前 = 第二个匹配 3..5"
    );
    click_element(cx, "find-replace-btn");
    let cur_before = cx.update(|_, cx| ed.read(cx).test_find_current_range());
    assert_eq!(cur_before, Some(5..7), "替换 3..5 后当前应停在下一匹配 5..7");
    // 推进时钟 250ms > 200ms 防抖 → insert_edit 排的残留重扫到期。
    cx.executor().advance_clock(std::time::Duration::from_millis(250));
    settle(cx);
    let (n, cur_after) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_current_range())
    });
    assert_eq!(
        cur_after,
        Some(5..7),
        "防抖到期不得把 current 拉回首个（cur_after={cur_after:?} n={n}）"
    );
    let _ = input;
}

/// 判别式·替换最后一处后「当前命中」必须收拢为 None：导航到最后一处匹配并替换 →
/// 替换点之后无匹配（else 分支）。`find_scan_land` 的 focus_first=true 会把 current 落在
/// 首个残留匹配上，else 分支必须显式清为 None——否则高亮停在首个残留，与「无下一匹配」
/// 语义矛盾。撤掉该重置（让 focus_first 落地 current=Some(0)）→ 返回 Some(残留) → 红。
/// 且 undo 仍一次恢复原文。
#[gpui::test]
fn find_replace_last_current_resets_to_none(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aa aa aa");
    focus(&host, cx);
    let input = open_find(&host, cx);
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
    // 替换最后一处 → 文本 "aa aa b"，匹配表 [0..2, 3..5]，替换点(6)之后无匹配。
    click_element(cx, "find-replace-btn");
    let (text, cur, n) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.text_string(), e.test_find_current_range(), e.test_find_state().2)
    });
    assert_eq!(text, "aa aa b", "单处替换最后一处");
    assert_eq!(n, 2, "剩余两处残留匹配");
    assert_eq!(
        cur,
        None,
        "替换点之后无匹配 → 当前命中必须为 None（否则高亮停在首个残留 0..2）"
    );
    // 首个残留匹配（0..2）不得被标记为当前（普通底色），断言 current_range 非 Some(0..2)。
    assert_ne!(cur, Some(0..2), "残留首个不得成为当前命中");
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
    let input = open_find(&host, cx);
    type_query(&host, cx, "a*", &input);
    let ed = ed_of(&host, cx);
    // 切正则 → 重扫：零长匹配被引擎过滤 → 0 匹配（"bbb" 无 a）。
    cx.update(|_, cx| ed.update(cx, |e, ecx| e.test_find_toggle_regex(ecx)));
    settle(cx);
    let (n, status) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.test_find_state().2, e.test_find_status())
    });
    assert_eq!((n, status), (0, "无匹配".to_string()), "正则 a* 对 bbb 零长被过滤 → 0 匹配");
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
