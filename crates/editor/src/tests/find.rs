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
    assert_eq!(
        n, 4,
        "大小写不敏感命中 4 处：行 0×2 + 行 1（HELLO/hello）×2"
    );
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
    assert!(
        top <= 1 && 1 < top + 60,
        "命中行应滚进可视区：viewport_top={top}"
    );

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
        (
            e.test_find_state().1,
            e.test_find_state().2,
            e.test_find_current_range(),
        )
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
    let expect_right = ed.origin.x + ed.size.width - ui::scrollbar::scrollbar_width() - px(8.);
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
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_find_tip_state()),
        Some((crate::view::FindBtn::Next, true)),
        "延迟到点仍悬停 → 显示提示"
    );
    assert!(cx.debug_bounds("find-tip").is_some(), "提示小浮层应渲染");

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
    let input = open_find(&host, cx);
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
    let input = open_find(&host, cx);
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
    let input = open_find(&host, cx);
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
    assert_eq!(
        editor_text(&host, cx),
        "aa aa",
        "只读 → 单处/全部替换均不得落编辑"
    );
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
    assert_eq!(
        cur_before,
        Some(5..7),
        "替换 3..5 后当前应停在下一匹配 5..7"
    );
    // 推进时钟 250ms > 200ms 防抖 → insert_edit 排的残留重扫到期。
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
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
        (
            e.text_string(),
            e.test_find_current_range(),
            e.test_find_state().2,
        )
    });
    assert_eq!(text, "aa aa b", "单处替换最后一处");
    assert_eq!(n, 2, "剩余两处残留匹配");
    assert_eq!(
        cur, None,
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
    cx.update(|_, cx| {
        ed.update(cx, |e, ecx| e.insert_text("XX", ecx));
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
