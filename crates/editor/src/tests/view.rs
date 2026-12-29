
// ---------------------------------------------------------------------------
// 视图
// ---------------------------------------------------------------------------
struct Host {
    ed: Entity<CodeEditor>,
}
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.ed.clone()
    }
}

fn open<'a>(cx: &'a mut TestAppContext, text: &str) -> (Entity<Host>, &'a mut VisualTestContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        ed.update(cx, |ed, _| ed.set_text(text));
        Host { ed }
    });
    let cx: &mut VisualTestContext = cx;
    settle(cx);
    (host, cx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        let _ = cx.refresh();
    }
    cx.run_until_parked();
}

fn focus(host: &Entity<Host>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let fh = ed.read(cx).focus_handle();
        window.focus(&fh, cx);
    });
    settle(cx);
}

fn editor_text(host: &Entity<Host>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| host.read(cx).ed.read(cx).text_string())
}

fn editor_selection(host: &Entity<Host>, cx: &mut VisualTestContext) -> Selection {
    cx.update(|_, cx| host.read(cx).ed.read(cx).selection())
}

fn window_handle(cx: &mut VisualTestContext) -> gpui::AnyWindowHandle {
    cx.windows().first().copied().expect("有窗口")
}

/// 模拟带 `click_count` 的鼠标按下（双击=2 / 三击=3），复用既有事件派发通道。
/// gpui 平台双击检测会递增 `click_count`（1→2→3…），测试直接构造该字段。
/// 按下后**不自动抬起**（保持 `dragging`，供「双击后按住拖动」类用例复用）。
fn simulate_multi_click_down(
    cx: &mut VisualTestContext,
    p: gpui::Point<gpui::Pixels>,
    click_count: usize,
) {
    cx.simulate_event(gpui::MouseDownEvent {
        position: p,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count,
        first_mouse: false,
    });
}

/// 双击/三击 = 按下 + 抬起（纯选词/选行用例；抬起后 `dragging` 复位）。
fn simulate_multi_click(
    cx: &mut VisualTestContext,
    p: gpui::Point<gpui::Pixels>,
    click_count: usize,
) {
    simulate_multi_click_down(cx, p, click_count);
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
}

#[gpui::test]
fn markdown_editor_renders_wysiwyg_styles(cx: &mut TestAppContext) {
    use std::ops::Range;
    use gpui::HighlightStyle;

    // Phase 1：`.md` 编辑区行渲染走「所见即所得」滤镜——记号淡化、正文富样式，
    // 且底层纯文本完全不变（光标/选区/撤销/保存走原路径，无「视觉↔字节」映射）。
    let text = "# 标题\n\n**加粗** `code` [链接](https://x) 与 *斜体*\n- 列表项\n> 引用\n";
    let (host, cx) = open(cx, text);

    // 非 md 语言不受滤镜影响（回归护栏：syntect 路径保持可用）
    let _rust_row = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
        ed.update(cx, |ed, _| ed.test_line_styles(window, 0))
    });

    // 切到 markdown → 启用滤镜
    let row0 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("markdown")));
        ed.update(cx, |ed, _| ed.test_line_styles(window, 0))
    });
    // 标题行：`#` 记号淡化 + 正文加粗
    assert!(
        row0.iter().any(|(_, s)| s.fade_out.is_some()),
        "标题记号（#）应淡化: {row0:?}"
    );
    assert!(
        row0.iter().any(|(_, s)| s.font_weight == Some(gpui::FontWeight::BOLD)),
        "标题正文应加粗: {row0:?}"
    );

    // 第 3 行：**加粗** `code` [链接](https://x) 与 *斜体*
    let row2 = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_line_styles(window, 2))
    });
    let has = |row: &[(Range<usize>, HighlightStyle)], pred: fn(&HighlightStyle) -> bool| {
        row.iter().any(|(_, s)| pred(s))
    };
    assert!(
        has(&row2, |s| s.font_weight == Some(gpui::FontWeight::BOLD)),
        "应渲染加粗: {row2:?}"
    );
    assert!(
        has(&row2, |s| s.font_style == Some(gpui::FontStyle::Italic)),
        "应渲染斜体: {row2:?}"
    );
    assert!(
        has(&row2, |s| s.background_color.is_some()),
        "行内代码应有底色: {row2:?}"
    );
    assert!(
        has(&row2, |s| s.fade_out.is_some()),
        "记号应淡化: {row2:?}"
    );
    assert!(
        has(&row2, |s| s.underline.is_some()),
        "链接应有下划线: {row2:?}"
    );

    // 底层文本保持不变（所见≠所得底稿仍是纯 Markdown）
    assert_eq!(editor_text(&host, cx), text);
}

/// 括号文本字符按嵌套层级着色（对齐 VS Code bracketPairColorization）：`build_rows`
/// 对含括号行把 `col..col+1` span 覆为 `bracket_guide_palette[depth % 3]`（与引导线
/// 同色池）；无括号行走零分配 Borrowed 分支、产物与纯语法一致。
///
/// 用无语法高亮语言（None）做精确断言：无基色 → 每行样式段恰为 bracket 覆色 span，
/// 可逐字符验深度取色与「邻近非括号字节零分配不变」（空）。
/// 字节列演算（col 皆字节下标）：
/// - 行 0 `fn f() {`：`(`4、`)`5、`{`7（均 d0 → palette[0]）；
/// - 行 1 `    if ok { foo(bar); }`：`{`10（d1）、`(`15/`)`19（d2）、`}`22（d1）
///   （"    if ok { foo(bar); }"：i4..9、{10、f12..15、`(`15、`)`19、`}`22）；
/// - 行 2 `    let n = 1;`：无括号 → 空。
#[gpui::test]
fn bracket_char_colorization_by_depth(cx: &mut TestAppContext) {
    use std::ops::Range;
    use gpui::HighlightStyle;

    let text = "fn f() {\n    if ok { foo(bar); }\n    let n = 1;\n}\n";
    let (host, cx) = open(cx, text);

    let palette = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_guide_palette());
    let bracket_chars = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_chars().to_vec());
    // 括号字符表已随 set_text 同步落地（打开/替换路径 `recompute_fold_brackets_full`），
    // 且按 (line,col) 升序——着色消费的数据源。
    assert!(!bracket_chars.is_empty(), "打开路径应同步落地括号字符表");

    let row = |cx: &mut VisualTestContext, l: usize| -> Vec<(Range<usize>, HighlightStyle)> {
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, _| ed.test_line_styles(window, l))
        })
    };

    // 行 0：单行配对 `(`/`)` 与开块 `{` 均 d0。
    let r0 = row(cx, 0);
    assert_eq!(
        r0,
        vec![
            (4..5, HighlightStyle { color: Some(palette[0]), ..Default::default() }),
            (5..6, HighlightStyle { color: Some(palette[0]), ..Default::default() }),
            (7..8, HighlightStyle { color: Some(palette[0]), ..Default::default() }),
        ],
        "行 0 括号字符应各按 d0 覆 palette[0]: {r0:?}"
    );

    // 行 1：嵌套两层——`{` d1 → palette[1]，`(`/`)` d2 → palette[2]，`}` d1。
    let r1 = row(cx, 1);
    assert_eq!(
        r1,
        vec![
            (10..11, HighlightStyle { color: Some(palette[1]), ..Default::default() }),
            (15..16, HighlightStyle { color: Some(palette[2]), ..Default::default() }),
            (19..20, HighlightStyle { color: Some(palette[2]), ..Default::default() }),
            (22..23, HighlightStyle { color: Some(palette[1]), ..Default::default() }),
        ],
        "行 1 嵌套括号应按 depth 覆 palette[d%3]、相邻非括号字节不变: {r1:?}"
    );

    // 无括号行：零分配 Borrowed 分支 → 空前基色下无任何样式段（与改动前逐位一致）。
    let r2 = row(cx, 2);
    assert!(r2.is_empty(), "无括号行应保持纯语法产物（空）: {r2:?}");
}

#[gpui::test]
fn large_rs_first_frame_colors_visible_area_sync(cx: &mut TestAppContext) {
    use std::ops::Range;
    use gpui::HighlightStyle;

    // 首屏同步上色回归（方案 A+B）：大 `.rs`（≥数百行、顶部含多行块注释 / 原始字符串
    // 跨行构造）打开**首帧**（空缓存、未预热、不 settle）走真实 `build_rows` 路径，可见区
    // **立即**有着色（不再先纯文本、后补色）。多行构造的作用域从文件头整段解析：闭界
    // 后的行不再被误染注释/字符串色（作用域跨行正确闭合，非逐行孤立上色）。第二段：
    // 首帧后下滚（真路径）仍连续上色。
    // 注：本引擎 `parse_line` 按行消费 syntect 的 scope ops，多行作用域的**内部行**（块
    // 注释中间行 / 原始字符串中间行）历来接不到 ops → 为空的既有行为，此处不作断言；
    // 断言的是「闭界后的解析正确」与「首帧可见区整体有色」。
    let mut lines: Vec<String> = vec![
        "// 顶部行注释".into(),
        "/* 块注释开始".into(),
        "   块注释中间行".into(),
        "   块注释结束 */".into(),
        "fn main() {".into(),
        "    // 函数内行注释".into(),
        "    let s = \"普通字符串\";".into(),
        "    let rs = r#\"原始字符串".into(),
        "        第一行".into(),
        "        第三行也是\"#;".into(),
        "    /* 第二个块".into(),
        "        继续 */".into(),
        "    let n: u64 = 1234;".into(),
        "    call();".into(),
        "}".into(),
    ];
    for i in 0..420 {
        lines.push(format!("fn pad{i}() {{ let v: u32 = {i}; // c{i} }}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);

    // 切到 Rust 语法后**立刻**（无中间渲染/预热/settle）走首帧 `build_rows`。
    let first = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
        ed.update(cx, |ed, _| ed.test_build_rows_first_frame(window, 0, 20))
    });
    assert!(first.len() >= 21, "首帧应返回可见行（实际 {} 行）", first.len());
    let color_of = |row: &[(Range<usize>, HighlightStyle)]| -> Option<gpui::Hsla> {
        row.iter().find(|(_, s)| s.color.is_some()).and_then(|(_, s)| s.color)
    };
    // 首帧可见区**整体有色**：绝大多数行有着色段（多行作用域内部行除外），不再整帧空白。
    let colored_rows = first.iter().filter(|(_, st)| !st.is_empty()).count();
    assert!(
        colored_rows >= 10,
        "首帧可见区应整体有色（≥10 行，实际 {colored_rows}/{} 行）——首帧不再被延后成空样式",
        first.len()
    );
    // 具体 token 即有着色（真语法解析，非占位）：注释 / 字符串 / 数字各归其色。
    let c_comment = color_of(&first[0].1).expect("顶部 // 行应有注释色");
    let c_string = color_of(&first[6].1).expect("字符串行应有字符串色");
    let c_number = color_of(&first[12].1).expect("数字行应有数字色");
    assert_ne!(c_string, c_comment, "字符串色 ≠ 注释色");
    assert_ne!(c_number, c_comment, "数字色 ≠ 注释色");
    // 多行块注释/原始字符串**闭界后的解析正确**（作用域跨行连续）：闭界后行不得被
    // 误染注释/字符串色——块注释闭界后的 `fn main`、原始字符串闭界后的行均为各自色。
    assert_ne!(
        color_of(&first[4].1),
        Some(c_comment),
        "块注释闭界后（fn main）不得误染注释色"
    );
    assert_ne!(
        color_of(&first[12].1),
        Some(c_comment),
        "第二个块注释闭界后（数字行）不得误染注释色"
    );
    assert_ne!(
        color_of(&first[13].1),
        Some(c_string),
        "原始字符串闭界后（call();）不得误染字符串色"
    );
    // 多行构造起点即入作用域：原始字符串开始行与普通字符串同色。
    assert_eq!(
        color_of(&first[7].1),
        Some(c_string),
        "原始字符串开始行应为字符串色（作用域从开始行接入）"
    );

    // 首帧后下滚（真路径，预热保存点 → `extend_down` 连续续栈）仍每行有色。
    let deep = cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 60, 100))
    });
    assert!(deep.len() >= 41, "下滚窗口应返回行（实际 {} 行）", deep.len());
    for (i, (text, st)) in deep.iter().enumerate() {
        assert!(
            !st.is_empty(),
            "下滚第 {i} 行（60+{i}，{text:?}）应有颜色（extend_down 续栈）"
        );
    }
}

#[gpui::test]
fn font_size_change_keeps_viewport_top_anchored(cx: &mut TestAppContext) {
    // 回归（2026-09-19 用户反馈）：编辑区 Ctrl+滚轮放大/缩小字号时窗口也跟着滚动。
    // 修复 = 行高变化时把滚动目标同比换算（同 PDF 的视口锚定）——视口顶部的内容点
    // 不随行高变化跳走。这里直接改字号覆盖（等价于 Ctrl+滚轮 / Ctrl+=/- 的落地路径），
    // 断言「滚动 px 按行高比缩放、顶部绝对视觉行不变」。
    let text = (1..=300).map(|i| format!("第{i}行")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 普通滚轮（非 Ctrl）滚到中段 → 作为缩放前的视口锚点。
    let b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(b.origin.x.as_f32() + b.size.width.as_f32() / 2.0),
        px(b.origin.y.as_f32() + b.size.height.as_f32() / 2.0),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-3000.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let (d1, lh1, f0) = cx.update(|_, cx| {
        let ed = ed.read(cx);
        (ed.test_desired_scroll_px(), ed.test_metrics().1, ed.font_size_px())
    });
    assert!(d1 > 0., "应先滚到中段（d1={d1}）");
    // 放大字号 → 行高变大 → 滚动目标应按行高比缩放（视口顶部内容点锚定）。
    ed.update(cx, |ed, cx| {
        ed.set_font_override(Some(f0 + 6.0));
        cx.notify();
    });
    settle(cx);
    let (d2, lh2) = cx.update(|_, cx| {
        let ed = ed.read(cx);
        (ed.test_desired_scroll_px(), ed.test_metrics().1)
    });
    assert!(lh2 > lh1, "放大后行高应变大：{lh1} → {lh2}");
    assert!(
        (d2 - d1 * (lh2 / lh1)).abs() < lh1 * 0.5,
        "滚动目标应按行高比缩放（锚定视口）：{d1} → {d2}（期望 {:.1}）",
        d1 * (lh2 / lh1)
    );
    let row1 = (d1 / lh1).floor();
    let row2 = (d2 / lh2).floor();
    assert!(
        (row2 - row1).abs() <= 2.0,
        "缩放后顶部所在绝对视觉行应不变：{row1} → {row2}"
    );
    // 缩小（回到略小于初始）→ 反向同样锚定。
    ed.update(cx, |ed, cx| {
        ed.set_font_override(Some(f0 - 2.0));
        cx.notify();
    });
    settle(cx);
    let (d3, lh3) = cx.update(|_, cx| {
        let ed = ed.read(cx);
        (ed.test_desired_scroll_px(), ed.test_metrics().1)
    });
    assert!(lh3 < lh2, "缩小后行高应变小：{lh2} → {lh3}");
    assert!(
        (d3 - d1 * (lh3 / lh1)).abs() < lh1 * 0.5,
        "缩小同样按行高比锚定：{d1} → {d3}（期望 {:.1}）",
        d1 * (lh3 / lh1)
    );
}

#[gpui::test]
fn refresh_metrics_skips_unchanged_font_compute(cx: &mut TestAppContext) {
    // 指纹门控：同样主题连续刷帧不再全量重算（跳过 resolve_font/ch_advance）；
    // 首帧必算一次；用户改字号（指纹变）后下一帧重算一次。
    let (host, cx) = open(cx, "foo\nbar");
    let c1 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metric_compute_count());
    assert_eq!(c1, 1, "首帧后度量应只全量重算一次（{c1}）");
    // 同样主题连续刷帧：指纹命中，不再走昂贵字体度量重算。
    settle(cx);
    let c2 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metric_compute_count());
    assert_eq!(c2, c1, "同样主题连续刷帧不应重算字体度量（{c1} → {c2}）");
    // 用户改字号：指纹变 → 下一帧重新全量重算。
    let f0 = cx.update(|_, cx| host.read(cx).ed.read(cx).font_size_px());
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, cx| {
        ed.set_font_override(Some(f0 + 4.0));
        cx.notify();
    });
    settle(cx);
    let c3 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metric_compute_count());
    assert_eq!(c3, c2 + 1, "字号变化后应再全量重算一次（{c2} → {c3}）");

    // 宿主每帧推送**同一**字号（panes.rs 姿势）：set_font_override 必须幂等 no-op，
    // 连续渲染 + 重复 setter 均不再抬 metric_compute_count（历史上每次置
    // metrics_ready=false → 每帧重算并清 row_width_cache/wrap_cache）。
    for _ in 0..3 {
        ed.update(cx, |ed, cx| {
            ed.set_font_override(Some(f0 + 4.0));
            cx.notify();
        });
        settle(cx);
    }
    let c4 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metric_compute_count());
    assert_eq!(
        c4, c3,
        "重复推送同字号 + 重复渲染不应重算字体度量（{c3} → {c4}）"
    );

    // 字号再次真正变化 → 才再重算一次。
    ed.update(cx, |ed, cx| {
        ed.set_font_override(Some(f0));
        cx.notify();
    });
    settle(cx);
    let c5 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metric_compute_count());
    assert_eq!(c5, c4 + 1, "字号真实变化后应再重算一次（{c4} → {c5}）");
}

#[gpui::test]
fn editor_bottom_pad_quantized_to_line_height(cx: &mut TestAppContext) {
    // 回归（专家评审 P4）：底部预留（横向滚动条厚 16px + 额外行高）向上量化到
    // line_height 整数倍——否则滚到底视口停在「行间半格」上，最后一行加载/点击
    // 命中/光标出现次像素误差。断言 pad 是行高的整数倍且 ≥ 一行。
    let (host, cx) = open(cx, "row0\nrow1\nrow2");
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let pad = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bottom_pad_px());
    let frac = pad / lh;
    assert!(
        (frac - frac.round()).abs() < 1e-3,
        "底部预留 {pad:.2}px 应为行高 {lh:.2}px 的整数倍，实际 {} 行",
        frac
    );
    assert!(pad >= lh, "底部预留应至少覆盖一行（{pad:.2} ≥ {lh:.2}）");
}

#[gpui::test]
fn editor_renders_list_and_rows(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "第一行\n第二行\n第三行");
    let wrap = cx
        .debug_bounds("ce-list-wrap")
        .expect("编辑器列表容器应渲染");
    assert!(wrap.size.height > px(0.));
    assert!(wrap.size.width > px(0.));
    // 回归（2026-09-15 实机验证）：`list()` 必须 `.size_full()` 撑满容器。
    // 否则 List 走 Infer 测量，高度=内容高，ListState 视口高=0，
    // 整块编辑区不绘制任何行（编辑区空白、看似“无法编辑”）。
    let viewport_h = cx.update(|_, cx| host.read(cx).ed.read(cx).list_viewport_height());
    assert!(
        viewport_h > 0.,
        "list 视口应被撑满（viewport_h={viewport_h}），否则可见行数为 0"
    );
    assert_eq!(editor_text(&host, cx), "第一行\n第二行\n第三行");
}

#[gpui::test]
fn typing_then_undo_redo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    let w = window_handle(cx);
    cx.simulate_keystrokes("abc");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "abc");

    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "");

    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "abc");
}

/// 只读门：宿主加载锁经 `set_readonly(true)` 后，打字/IME/Paste/剪切/程序化
/// insert_text/undo/redo 均不得改动缓冲；宿主换装（set_text）仍不受只读门限制。
#[gpui::test]
fn readonly_blocks_all_edit_paths_but_allows_host_install(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc");
    focus(&host, cx);
    let w = window_handle(cx);
    cx.simulate_keystrokes("x");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc");
    let ed = ed_of(&host, cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_readonly(true)));
    assert!(cx.update(|_, cx| ed.read(cx).is_readonly()));
    settle(cx);

    // 真实键盘打字 + Ctrl+V（window Paste 动作）/ Ctrl+X（有选区）+ Ctrl+Z / Ctrl+Y。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("PASTE".to_string()));
    cx.simulate_keystrokes("yz");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "只读期键入不得改缓冲");
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-v").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "只读期 Ctrl+V 不得改缓冲");
    cx.update(|_, cx| ed.update(cx, |e, cx| e.set_selection_range(0..1, cx)));
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-x").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "只读期剪切不得删选区");
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "只读期 undo 不得改缓冲");
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "只读期 redo 不得改缓冲");

    // 程序化粘贴 / insert_text / IME（gpui 输入宿主入口 → apply_edit）同门拒绝。
    cx.update(|_, cx| ed.update(cx, |e, cx| e.paste_text("P", cx)));
    cx.update(|_, cx| ed.update(cx, |e, cx| e.insert_text("I", cx)));
    cx.update(|window, cx| {
        use gpui::EntityInputHandler as _;
        ed.update(cx, |e, cx| {
            e.replace_text_in_range(None, "IME", window, cx)
        });
    });
    settle(cx);
    assert_eq!(editor_text(&host, cx), "xabc", "程序化/IME 编辑均不得改缓冲");

    // 宿主整篇换装不走编辑主链：只读期仍可正常安装内容。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_text("host-install")));
    settle(cx);
    assert_eq!(editor_text(&host, cx), "host-install", "set_text 宿主换装应绕过只读门");
    assert!(cx.update(|_, cx| ed.read(cx).is_readonly()));
}

/// P0 红测：撤销后再编辑 → Ctrl+Y 重做必须失效（重做分支作废）。
/// 修复前：撤销后输入 "x" 时 `UndoManager::start_tx` 因 pending=None 早退、未清
/// redo_stack，Ctrl+Y 仍把旧事务 "abc" 以旧坐标重放到已含 "x" 的缓冲区 → 文本变
/// "abcx" 而非保持 "x"。
#[gpui::test]
fn undo_then_edit_invalidates_redo(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    let w = window_handle(cx);
    cx.simulate_keystrokes("abc");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "abc");

    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "");

    // 撤销后再编辑：重做分支应作废。
    cx.simulate_keystrokes("x");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "x");

    // Ctrl+Y 不得把旧 "abc" 重放回来：文本必须仍为 "x"。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "x", "撤销后新编辑应清空 redo，文本仍为 x");
}

#[gpui::test]
fn undo_preserves_scroll_position(cx: &mut TestAppContext) {
    // 回归（用户实测「源码编辑区撤销后视口跳回顶部」）：undo 尾段 `resync_list(true)`
    // 强制回顶、随后 `reveal_caret` 只把光标滚回可视区——正在编辑的附近内容被无端
    // 重置。修复 = 编辑前捕获视口顶行逻辑行、重放 + 选区恢复后锚回：撤销前后滚动
    // 位置必须**逐像素不变**。
    let text = (0..200).map(|i| format!("line{i:03}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1).max(1.);
    // 滚动到中段（第 60 行顶），光标定位到该可见行行首。
    ed.update(cx, |ed, _| ed.test_scroll_to_px(60.0 * lh));
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(60, 0));
    ed.update(cx, |ed, _| ed.set_caret_to(off));
    settle(cx);
    let before = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());
    assert_eq!(before, (60, 0.0), "初始滚动顶 = 第 60 行（{before:?}）");
    // 在可见行输入一个字符（不改行结构），随即撤销。
    ed.update(cx, |ed, cx| ed.insert_text("x", cx));
    settle(cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    let after = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());
    assert_eq!(
        before, after,
        "撤销后视口滚动位置应保持不变（{before:?} → {after:?}）"
    );
    assert_eq!(editor_text(&host, cx), text, "撤销应还原刚输入的字符");
}

#[gpui::test]
fn redo_preserves_scroll_position(cx: &mut TestAppContext) {
    // 镜像 `undo_preserves_scroll_position`：Ctrl+Y 重做同样不得跳走视口。
    let text = (0..200).map(|i| format!("line{i:03}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1).max(1.);
    ed.update(cx, |ed, _| ed.test_scroll_to_px(60.0 * lh));
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(60, 0));
    ed.update(cx, |ed, _| ed.set_caret_to(off));
    settle(cx);
    let before = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());
    assert_eq!(before, (60, 0.0), "初始滚动顶 = 第 60 行（{before:?}）");
    ed.update(cx, |ed, cx| ed.insert_text("x", cx));
    settle(cx);
    let w = window_handle(cx);
    // 撤销 + 重做一轮：视口滚动位置应始终不变。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    settle(cx);
    let after = cx.update(|_, cx| ed.read(cx).test_text_scroll_top());
    assert_eq!(
        before, after,
        "重做后视口滚动位置应保持不变（{before:?} → {after:?}）"
    );
    assert_ne!(editor_text(&host, cx), text, "重做应恢复刚输入的字符");
}

#[gpui::test]
fn caret_and_backspace(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "ab");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(1));
    settle(cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("backspace").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "b");
    // 回退后光标在 0
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), 0);
}

#[gpui::test]
fn select_all_then_type_replaces(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "hello");
    focus(&host, cx);
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-a").unwrap());
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 0..5);
    cx.simulate_keystrokes("x");
    settle(cx);
    assert_eq!(editor_text(&host, cx), "x");
}

#[gpui::test]
fn mouse_click_places_caret_on_second_row(cx: &mut TestAppContext) {
    let text = "row0\nrow1\nrow2";
    let (host, cx) = open(cx, text);
    // 取行高，点击第 2 行文本区
    let lh = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_metrics().1
    });
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let fh = ed.read(cx).focus_handle();
        window.focus(&fh, cx);
    });
    settle(cx);
    let y = px(lh * 1.5); // 第 2 行中部
    let x = px(4.); // gutter 内 → 列 0
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), "row0\n".len(), "应落到第 2 行行首");
}

#[gpui::test]
fn fold_block_heuristic_detects_indent_blocks(cx: &mut TestAppContext) {
    let text = "fn foo() {\n    a();\n    b();\n}\nfn bar() {\n    c();\n}";
    let (host, cx) = open(cx, text);
    let ends = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        // 0 行块：缩进 0，直到同缩进 "}" → [0,3)；4 行块（单行体）→ [4,6)。
        (ed.test_fold_block_end(0), ed.test_fold_block_end(4))
    });
    assert_eq!(ends, (Some(3), Some(6)));
    // 文件末行无后续块 → 不可折叠。
    let none = cx.update(|_, cx| host.read(cx).ed.read(cx).test_fold_block_end(6));
    assert_eq!(none, None);
}

#[gpui::test]
fn fold_reduces_scroll_range_and_expand_restores(cx: &mut TestAppContext) {
    let text = (0..20).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(5, 10)));
    settle(cx);
    let folded = cx.update(|_, cx| host.read(cx).ed.read(cx).test_scroll_item_count());
    // 折叠 [5,10) 隐藏 4 行 → 量程条目数应相对全文减少。
    assert!(folded < 20 + 8, "折叠后量程条目数应缩小（folded={folded}）");
    // 再次 toggle（同为 start）→ 展开恢复。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(5, 10)));
    settle(cx);
    let expanded = cx.update(|_, cx| host.read(cx).ed.read(cx).test_scroll_item_count());
    assert!(expanded > folded, "展开后量程条目数应恢复（{folded} → {expanded}）");
}

#[gpui::test]
fn click_maps_through_fold_to_logical_line(cx: &mut TestAppContext) {
    // 20 行折叠 [5,10)（隐藏 6..9）。视觉行 7 = 逻辑行 11：点击应命中 11 行行首。
    let text = (0..20).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(5, 10)));
    settle(cx);
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let y = px(lh * 7.5); // 视觉行 7
    let x = px(4.); // 行号列内 → 列 0
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    let head = editor_selection(&host, cx).head();
    let expected = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(11, 0));
    assert_eq!(head, expected, "点击视觉行 7 应命中折叠后的逻辑行 11（{head} vs {expected}）");
}

#[gpui::test]
fn gutter_click_toggles_active_fold(cx: &mut TestAppContext) {
    let text = (0..20).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(5, 10)));
    settle(cx);
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    // 点击折叠首行（视觉行 5）gutter → 展开。
    let y = px(lh * 5.5);
    let x = px(2.);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().is_empty()),
        "点击折叠首行 gutter 应展开折叠"
    );
}

#[gpui::test]
fn typing_inside_folded_body_expands_fold(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "aaa\nbbb\nccc\nddd");
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(1, 3))); // 隐藏行 2
    settle(cx);
    // 把光标直接放进隐藏行 2 中间，键入 → 自动展开并写入。
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(2, 1));
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_caret_to(off)));
    focus(&host, cx);
    cx.simulate_keystrokes("X");
    settle(cx);
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().is_empty()),
        "编辑折叠体内应自动展开折叠"
    );
    // 行 0="aaa" 行 1="bbb" 行 2="ccc"（被折叠隐藏）行 3="ddd"：在行 2 第 1 列插 X。
    assert_eq!(editor_text(&host, cx), "aaa\nbbb\ncXcc\nddd");
}

#[gpui::test]
fn ctrl_shift_bracket_folds_and_unfolds(cx: &mut TestAppContext) {
    let text = "fn foo() {\n    a();\n    b();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let w = window_handle(cx);
    // 光标在 0 行：Ctrl+Shift+[ → 折叠 [0,3)。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-shift-[").unwrap());
    settle(cx);
    let folds = cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().to_vec());
    assert_eq!(folds, vec![Fold { start: 0, end: 3 }]);
    // Ctrl+Shift+] → 展开。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-shift-]").unwrap());
    settle(cx);
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().is_empty()),
        "Ctrl+Shift+] 应展开折叠"
    );
}

#[gpui::test]
fn ruler_x_computed_from_metric_and_moves_with_hscroll(cx: &mut TestAppContext) {
    // 长行文档让横向可视范围/滚动条可用。
    let text = "x".repeat(300);
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    // 测试窗 1920 宽 > 80 列标尺位置 → 标尺在可视区。
    let avail_w = cx.update(|_, cx| host.read(cx).ed.read(cx).test_content_w_px());
    let x0 = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_ruler_x(80, avail_w))
        .expect("80 列标尺应在可视区");
    assert!(
        (x0 - (gutter + 80.0 * cw)).abs() < 1.0,
        "标尺 x 应 = gutter + col*char_width（x0={x0}）"
    );
    // 横向滚动 ≥5 格 → 标尺随内容左移约 300px。
    let ed_b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + 50.),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(300.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "应真正横向滚动（hscroll={hscroll}）");
    let x1 = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_ruler_x(80, avail_w))
        .expect("80 列标尺滚动后仍应在可视区");
    assert!(
        (x1 - (x0 - hscroll)).abs() < 1.0,
        "标尺应随内容左移 hscroll（x0={x0} x1={x1} hscroll={hscroll}）"
    );
}

#[gpui::test]
fn fold_candidates_detected_for_indented_blocks(cx: &mut TestAppContext) {
    // 打开即自动探测：内层 if 块 + 外层函数块（可嵌套）。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    let cands = cx.update(|_, cx| host.read(cx).ed.read(cx).test_fold_candidates().to_vec());
    // 落地点按 `start` 升序（`candidate_starting_at` 二分查询依赖排序）；集合不变。
    assert_eq!(cands, vec![Fold { start: 0, end: 5 }, Fold { start: 1, end: 3 }]);
    // gutter 指示器口径：候选起点行有标记。
    let marks = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_has_fold_or_candidate(0),
            ed.test_has_fold_or_candidate(1),
            ed.test_has_fold_or_candidate(2),
        )
    });
    assert_eq!(marks, (true, true, false));
}

#[gpui::test]
fn gutter_click_on_candidate_creates_fold(cx: &mut TestAppContext) {
    // 候选已自动探测但未激活：点击 candidate 起点行的 gutter → 创建激活折叠。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    // 确认尚未激活。
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().is_empty()),
        "打开时不应有激活折叠"
    );
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    // 视觉行 1 = 逻辑行 1（if 块候选）。
    let y = px(lh * 1.5);
    let x = px(2.);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    let folds = cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().to_vec());
    assert_eq!(folds, vec![Fold { start: 1, end: 3 }], "点击候选起点应创建激活折叠");
}

#[gpui::test]
fn fold_arrow_state_tracks_candidate_vs_folded(cx: &mut TestAppContext) {
    // 折叠箭头状态 = 渲染/测试共用的单一权威（`fold_arrow_state`）：
    // 候选起点 → Some(false)「▾」；点击折叠（test_toggle_fold_at 与 gutter 点击同一
    // 路径 `toggle_fold_at`）成激活折叠 → Some(true)「▸」；普通行 → None 不画箭头。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(0)),
        Some(false),
        "候选起点：下向「▾」"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(1)),
        Some(false),
        "候选起点：下向「▾」"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(2)),
        None,
        "普通行：不画箭头"
    );
    // 折叠 if 块候选 → 激活折叠 → Some(true)「▸」；外层 fn 仍是候选「▾」。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(1)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(1)),
        Some(true),
        "已折叠首行：右向「▸」"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(0)),
        Some(false),
        "外层候选不受激活折叠影响：仍「▾」"
    );
    // 再次 toggle（同为 start）→ 展开 → 回落为候选「▾」。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(1)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_fold_arrow_state(1)),
        Some(false),
        "展开后回落为候选「▾」"
    );
}

#[gpui::test]
fn gutter_fold_arrow_renders_right_of_line_number(cx: &mut TestAppContext) {
    // 折叠/候选行渲染 `ce-fold-arrow`，且箭头**字形**在固定槽内（槽恒存在、位于
    // 行号右侧：槽左缘 = 数字格右缘 = 行号锚点）。行号锚点可测信号 = 槽左缘：
    //   = gutter 右缘 − 右内边距(6) − 槽宽(14)（FOLD_ARROW_SLOT_PX，见 view/mod.rs）。
    let text = "fn a() {\n    x();\n}";
    let (host, cx) = open(cx, text);
    // 打开即有候选起点（未折叠）→ 箭头在槽内右侧。
    let gutter = cx.debug_bounds("ce-gutter").expect("行号列应渲染");
    let slot = cx.debug_bounds("ce-gutter-arrow-slot").expect("箭头槽应恒存在");
    let arrow = cx.debug_bounds("ce-fold-arrow").expect("候选行应渲染折叠箭头");
    let gutter_right = gutter.origin.x.as_f32() + gutter.size.width.as_f32();
    let slot_left = slot.origin.x.as_f32();
    let slot_right = slot_left + slot.size.width.as_f32();
    assert!(
        (slot_left - (gutter_right - 6.0 - 14.0)).abs() <= 1.0,
        "槽左缘（行号锚点）应 = gutter 右缘 − 右内边距 − 槽宽（{slot_left} vs {}）",
        gutter_right - 6.0 - 14.0
    );
    // 箭头字形右对齐在槽内：左缘 ≥ 槽左缘、右缘 ≤ 槽右缘。
    assert!(
        arrow.origin.x.as_f32() + 0.5 >= slot_left,
        "箭头应位于行号右侧的槽内（箭头左缘 {} ≥ 槽左缘 {slot_left}）",
        arrow.origin.x.as_f32()
    );
    assert!(
        arrow.origin.x.as_f32() + arrow.size.width.as_f32() <= slot_right + 0.5,
        "箭头不应越出槽右缘"
    );
    assert!(
        slot_right <= gutter_right + 0.5,
        "箭头槽不应越出 gutter（宽度口径未含槽会被 overflow_hidden 裁掉）"
    );
    // 折叠候选 → 激活折叠：箭头仍在（方向「▸/▾」由 fold_arrow_state 保证）。
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(0)));
    settle(cx);
    assert!(
        cx.debug_bounds("ce-fold-arrow").is_some(),
        "已折叠行应仍渲染折叠箭头"
    );
}

#[gpui::test]
fn gutter_fold_arrow_keeps_number_anchor(cx: &mut TestAppContext) {
    // 回归锁（用户真机：行号被箭头左推、带/不带箭头行错位）：折叠切换前后
    // 数字右缘锚点（= 箭头槽左缘）必须纹丝不动（±1px）。修复前 `justify_end`
    // 把「行号+箭头」整组右对齐 → 有箭头行数字被左推（实测 diff 10px）。
    let text = "fn a() {\n    x();\n}";
    let (host, cx) = open(cx, text);
    let anchor0 = cx
        .debug_bounds("ce-gutter-arrow-slot")
        .expect("箭头槽应恒存在")
        .origin
        .x
        .as_f32();
    let num0 = cx.debug_bounds("ce-gutter-number").expect("数字格应渲染");
    let num_right0 = num0.origin.x.as_f32() + num0.size.width.as_f32();
    assert!(
        (num_right0 - anchor0).abs() <= 1.0,
        "数字右缘应钉在槽左缘（{num_right0} vs {anchor0}）"
    );
    // 折叠候选 → 激活折叠（箭头仍在，方向从「▾」→「▸」）。
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(0)));
    settle(cx);
    let anchor1 = cx
        .debug_bounds("ce-gutter-arrow-slot")
        .expect("箭头槽仍恒存在")
        .origin
        .x
        .as_f32();
    let num1 = cx.debug_bounds("ce-gutter-number").expect("数字格仍渲染");
    let num_right1 = num1.origin.x.as_f32() + num1.size.width.as_f32();
    assert!(
        (anchor1 - anchor0).abs() <= 1.0,
        "折叠切换前后行号锚点应不变（{anchor0} → {anchor1}）"
    );
    assert!(
        (num_right1 - num_right0).abs() <= 1.0,
        "折叠切换前后数字右缘应不变（{num_right0} → {num_right1}）"
    );
}

#[gpui::test]
fn gutter_fold_arrow_absent_on_plain_rows(cx: &mut TestAppContext) {
    // 无折叠候选、无激活折叠的普通文档：不渲染任何折叠箭头（槽仍占位但空着）。
    let (_host, cx) = open(cx, "aaa\nbbb\nccc");
    assert!(
        cx.debug_bounds("ce-fold-arrow").is_none(),
        "无可折叠行时不应渲染折叠箭头"
    );
}

#[gpui::test]
fn folded_row_highlight_bg_tracks_fold_state(cx: &mut TestAppContext) {
    // 已折叠行的整行背景 `ce-fold-row-bg`：折叠激活后出现在折叠首行；候选（未
    // 折叠）行与普通行都没有。用 test_toggle_fold_at 走「候选未折叠 → 折叠 →
    // 展开」三态，断言背景随折叠出现/消失。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 候选未折叠：候选行（line 0/1）与普通行都不渲染折叠背景。
    assert!(
        cx.debug_bounds("ce-fold-row-bg").is_none(),
        "候选未折叠时不渲染折叠行背景"
    );
    // 折叠 if 块候选（line 1）→ 激活折叠 → 折叠首行出现背景，且铺满整行（高 = 行高）。
    // `test_toggle_fold_at` 不比真机 gutter 点击（聚焦自带 notify）——显式 notify 让
    // 下一帧按折叠态重建行元素（与 `fold_arrow_state` 渲染/测试同口径）。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(1)));
    cx.update(|_, cx| ed.update(cx, |_, cx| cx.notify()));
    settle(cx);
    let bg = cx
        .debug_bounds("ce-fold-row-bg")
        .expect("已折叠首行应渲染整行背景");
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    assert!(
        (bg.size.height.as_f32() - lh).abs() < 1.0,
        "背景应铺满整行（高 {} vs 行高 {lh}）",
        bg.size.height.as_f32()
    );
    // 再次 toggle（同 start）→ 展开 → 背景消失。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_toggle_fold_at(1)));
    cx.update(|_, cx| ed.update(cx, |_, cx| cx.notify()));
    settle(cx);
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().folds().is_empty()),
        "再次 toggle 后折叠应已展开"
    );
    assert!(
        cx.debug_bounds("ce-fold-row-bg").is_none(),
        "展开后折叠背景应消失"
    );
}

#[gpui::test]
fn fold_row_bg_fainter_than_selection_bg_both_themes(cx: &mut TestAppContext) {
    // 选区底 = **半透明补偿色**（rgba 钉死 + 叠编辑区底复合验证 = 目标取色值）；
    // 折叠/光标行底 = 不透明 token（暗 #172931/#242525、亮 折叠 #E6EFF8 / 光标行 #DFEAF7）。
    // 「折叠/光标行比选区更贴背景」的亮度/luminance 语义按**选区复合目标色**比较
    // （半透明 fill 自身的 luminance 不代表实际观感——像素观感是 alpha×fill 叠底）。
    let (host, cx) = open(cx, "a\nb");
    let read_bg = |host: &Entity<Host>, cx: &mut VisualTestContext| -> (gpui::Hsla, gpui::Hsla, gpui::Hsla) {
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_sel_and_fold_bg())
    };
    // WCAG 相对 luminance（线性化 sRGB 三通道加权）。
    let luminance = |c: &gpui::Hsla| -> f32 {
        let c: gpui::Rgba = (*c).into();
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    // 同一 WCAG 公式，输入为 (r,g,b) 三元组（合成后颜色用）。
    let luminance_rgb = |(r, g, b): (f32, f32, f32)| -> f32 {
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    };
    // alpha×fill + (1-alpha)×bg 的 RGB 合成（0..1 线性）。
    let composite_rgb = |c: &gpui::Hsla, bg: &gpui::Hsla| -> (f32, f32, f32) {
        let c: gpui::Rgba = (*c).into();
        let bg: gpui::Rgba = (*bg).into();
        let a = c.a;
        (
            a * c.r + (1.0 - a) * bg.r,
            a * c.g + (1.0 - a) * bg.g,
            a * c.b + (1.0 - a) * bg.b,
        )
    };
    let near = |v: f32, t: f32| (v - t).abs() < 0.01;
    // 折叠/光标行 vs 选区**复合目标**：dev(行底) < dev(选区目标，相对内容底)。
    let assert_fainter_than_sel =
        |sel: &gpui::Hsla, c: &gpui::Hsla, bg: &gpui::Hsla, mode: &str| {
            let sel_dev = (luminance_rgb(composite_rgb(sel, bg)) - luminance(bg)).abs();
            let c_dev = (luminance(c) - luminance(bg)).abs();
            assert!(
                c_dev < sel_dev,
                "{mode}：该底应比选区复合目标更贴背景（dev {c_dev} < {sel_dev}）"
            );
        };
    // 未初始化主题默认 Light：精确色值 + 半透明 + 复合目标验证。
    let (l_sel, l_fold, l_active) = read_bg(&host, cx);
    assert_eq!(l_sel, gpui::rgba(0xadd6ffb3).into(), "亮：选区底 = rgba(0xADD6FFB3)");
    assert!(l_sel.a < 1.0, "亮：选区底应半透明（竖线穿选区透出）");
    assert_eq!(l_fold, gpui::rgb(0xe6eff8).into(), "亮：折叠底 = #E6EFF8");
    assert_eq!(l_active, gpui::rgb(0xdfeaf7).into(), "亮：光标行底 = #DFEAF7");
    assert_ne!(l_active, l_fold, "亮：光标行 ≠ 折叠行（两色已区分）");
    // 亮：rgba(0xADD6FFB3) 叠 #FFFFFF 应复合出目标 #C5E2FF=(197,226,255)。
    // α=179/255≈0.702：R=173*0.702+255*0.298≈197，G=214*0.702+255*0.298≈226，B=255。
    let (lr, lg, lb) = composite_rgb(&l_sel, &gpui::rgb(0xffffff).into());
    assert!(
        near(lr, 197.0 / 255.0) && near(lg, 226.0 / 255.0) && near(lb, 255.0 / 255.0),
        "亮：半透明选区复合应=#C5E2FF（{lr}/{lg}/{lb}）"
    );
    assert_fainter_than_sel(&l_sel, &l_fold, &gpui::rgb(0xffffff).into(), "亮底折叠");
    // 切暗 → 重渲染后读回：精确色值 + 半透明 + 复合目标验证（暗色光标行 ≠ 折叠行）。
    cx.update(|_, cx| {
        ui::theme::Theme::set(ui::theme::ThemeMode::Dark, cx)
    });
    settle(cx);
    let (d_sel, d_fold, d_active) = read_bg(&host, cx);
    assert_eq!(d_sel, gpui::rgba(0x3ab5e973).into(), "暗：选区底 = rgba(0x3AB5E973)");
    assert!(d_sel.a < 1.0, "暗：选区底应半透明（竖线穿选区透出）");
    assert_eq!(d_fold, gpui::rgb(0x172931).into(), "暗：折叠底 = #172931");
    assert_eq!(d_active, gpui::rgb(0x242525).into(), "暗：光标行底 = #242525");
    assert_ne!(d_active, d_fold, "暗：光标行 ≠ 折叠行（两色已区分）");
    // 暗：rgba(0x3AB5E973) 叠 #121314 应复合出目标 #245C74=(36,92,116)。
    let (dr, dg, db) = composite_rgb(&d_sel, &gpui::rgb(0x121314).into());
    assert!(
        near(dr, 36.0 / 255.0) && near(dg, 92.0 / 255.0) && near(db, 116.0 / 255.0),
        "暗：半透明选区复合应=#245C74（{dr}/{dg}/{db}）"
    );
    assert_fainter_than_sel(&d_sel, &d_fold, &gpui::rgb(0x121314).into(), "暗底折叠");
    assert_fainter_than_sel(&d_sel, &d_active, &gpui::rgb(0x121314).into(), "暗底光标行");
}

#[gpui::test]
fn active_line_bg_highlights_cursor_row_when_focused(cx: &mut TestAppContext) {
    // 新增「光标所在行整行高亮」：编辑器持焦且 head 落行内 → 该行铺 `ce-active-line-bg`。
    // 未聚焦不渲染；聚焦后默认光标（head=0）在首行 → 首行渲染且高=行高；光标移到另一行
    // → 高亮转移到新行（y 随行移动）。active 按帧现算、不受光标闪烁影响。
    let (host, cx) = open(cx, "aaa\nbbb\nccc\nddd\neee");
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_none(),
        "未聚焦时不应渲染光标行高亮"
    );
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    // 聚焦 → 默认光标在首行 → 首行出现高亮，铺满整行（高=行高）。
    focus(&host, cx);
    let bg = cx
        .debug_bounds("ce-active-line-bg")
        .expect("持焦时光标行应渲染整行高亮");
    assert!(
        (bg.size.height.as_f32() - lh).abs() < 1.0,
        "高亮应铺满整行（高 {} vs 行高 {lh}）",
        bg.size.height.as_f32()
    );
    assert!(
        (bg.origin.y.as_f32() - 0.0).abs() < 1.0,
        "默认光标在首行：高亮 y 应=首行顶（{}）",
        bg.origin.y.as_f32()
    );
    // 光标移到第 3 行（行索引 2，0 基）→ 高亮转移到该行（y ≈ 2×行高），首行不再高亮。
    let off2 = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(2, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off2..off2, cx));
    });
    settle(cx);
    let bg2 = cx
        .debug_bounds("ce-active-line-bg")
        .expect("光标移到第 3 行后该行应高亮");
    assert!(
        (bg2.origin.y.as_f32() - 2.0 * lh).abs() < 1.0,
        "高亮应转移到新光标行（y {} vs 期望 {}）",
        bg2.origin.y.as_f32(),
        2.0 * lh
    );
}

#[gpui::test]
fn active_line_bg_highlights_cursor_row_number_gutter(cx: &mut TestAppContext) {
    // 光标行整行高亮**延伸到行号列**：行号单元格随行高亮（复用既有行高亮底色，
    // 见 `gutter_items_for` 的 fold/active 两档判定）。未聚焦不渲染；聚焦后默认光标
    // 在首行 → 首行行号格高亮（y≈0、高≈行高）；光标移到第 3 行 → 高亮转移到该行
    // （y≈2×行高）；存在非坍缩选区（文字被选中）时整行高亮让位 → 行号格高亮消失。
    let (host, cx) = open(cx, "aaa\nbbb\nccc\nddd\neee");
    assert!(
        cx.debug_bounds("ce-gutter-active-bg").is_none(),
        "未聚焦时行号列不应渲染光标行高亮"
    );
    let (_, lh, gw) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 聚焦 → 默认光标在首行 → 首行行号格出现高亮，高=行高、y=首行顶、宽=整行号列宽。
    focus(&host, cx);
    let bg = cx
        .debug_bounds("ce-gutter-active-bg")
        .expect("持焦后首行行号格应高亮");
    assert!(
        (bg.size.height.as_f32() - lh).abs() < 1.0,
        "行号格高亮高应=行高（{} vs 行高 {lh}）",
        bg.size.height.as_f32()
    );
    assert!(
        (bg.origin.y.as_f32() - 0.0).abs() < 1.0,
        "默认光标在首行：行号格高亮 y 应=首行顶（{}）",
        bg.origin.y.as_f32()
    );
    assert!(
        (bg.size.width.as_f32() - gw).abs() < 1.0,
        "行号格高亮宽应=整行号列宽（{} vs 行号列宽 {gw}）——宽≈0 时背景不可见",
        bg.size.width.as_f32()
    );
    // 行号**数字本身**高亮（强调色）：数字格与单元格高亮同位置同尺寸（首行 y≈0）。
    let num = cx
        .debug_bounds("ce-gutter-number-active")
        .expect("持焦后活动行行号数字应挂高亮 selector");
    assert!(
        (num.origin.y.as_f32() - bg.origin.y.as_f32()).abs() < 1.0
            && (num.size.height.as_f32() - bg.size.height.as_f32()).abs() < 1.0,
        "活动行数字应与单元格高亮同 y/高（num y {} 高 {}；bg y {} 高 {}）",
        num.origin.y.as_f32(),
        num.size.height.as_f32(),
        bg.origin.y.as_f32(),
        bg.size.height.as_f32()
    );
    assert!(
        (num.origin.y.as_f32() - 0.0).abs() < 1.0,
        "默认光标在首行：活动行数字 y 应=首行顶（{}）",
        num.origin.y.as_f32()
    );
    // 光标移到第 3 行（行索引 2，0 基）→ 行号列高亮转移到该行（y ≈ 2×行高）。
    let off2 = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(2, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off2..off2, cx));
    });
    settle(cx);
    let bg2 = cx
        .debug_bounds("ce-gutter-active-bg")
        .expect("光标移到第 3 行后该行号格应高亮");
    assert!(
        (bg2.origin.y.as_f32() - 2.0 * lh).abs() < 1.0,
        "行号格高亮应转移到新光标行（y {} vs 期望 {}）",
        bg2.origin.y.as_f32(),
        2.0 * lh
    );
    let num2 = cx
        .debug_bounds("ce-gutter-number-active")
        .expect("光标移到第 3 行后活动行数字应跟随");
    assert!(
        (num2.origin.y.as_f32() - 2.0 * lh).abs() < 1.0,
        "活动行数字应转移到新光标行（y {} vs 期望 {}）",
        num2.origin.y.as_f32(),
        2.0 * lh
    );
    // 选中文字（非坍缩选区）→ 整行高亮让位给选中字符 → 行号格高亮消失。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(0..3, cx));
    });
    settle(cx);
    assert!(
        cx.debug_bounds("ce-gutter-active-bg").is_none(),
        "存在非坍缩选区时行号列不应渲染光标行高亮"
    );
    assert!(
        cx.debug_bounds("ce-gutter-number-active").is_none(),
        "存在非坍缩选区时活动行数字高亮应消失"
    );
}

#[gpui::test]
fn active_line_bg_requires_focus(cx: &mut TestAppContext) {
    // 光标行整行高亮**强依赖持焦**：未持焦时移动光标（notify + settle 重建行元素）
    // 不产生任何高亮；持焦瞬间该高亮才出现在光标所在行。这从状态层锁死「失焦 →
    // 背景不出现/消失」语义（`active = focused && head 落行内`，见 `build_rows`；
    // 真正的 `on_blur` 事件派发在 gpui 测试环境不触发，故用「未持焦 + 移动光标」
    // 直接断言 `focused=false` 分支——光标行判定与焦点态解耦，二者都各自可测）。
    let text = "aaa\nbbb\nccc";
    let (host, cx) = open(cx, text);
    // 未持焦：把光标移到第 2 行并重建 → 仍无高亮（focused=false 直接短路）。
    let off1 = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(1, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off1..off1, cx));
    });
    settle(cx);
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_none(),
        "未持焦时光标所在行不得渲染高亮"
    );
    // 聚焦 → 光标（head）所在第 2 行立即出现高亮，且高度=行高、y 落在该行。
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    focus(&host, cx);
    let bg = cx
        .debug_bounds("ce-active-line-bg")
        .expect("持焦后光标所在行应渲染整行高亮");
    assert!(
        (bg.size.height.as_f32() - lh).abs() < 1.0,
        "高亮应铺满整行（高 {} vs 行高 {lh}）",
        bg.size.height.as_f32()
    );
    assert!(
        (bg.origin.y.as_f32() - lh).abs() < 1.0,
        "高亮应在光标所在第 2 行（y {} vs 期望 {lh}）",
        bg.origin.y.as_f32()
    );
}

#[gpui::test]
fn active_line_bg_yields_to_folded_row_bg(cx: &mut TestAppContext) {
    // 光标所在行恰为已折叠首行：`ce-fold-row-bg` 优先、`ce-active-line-bg` 不渲染
    // （折叠优先、互斥，见 `row_element` 的 `rd.folded.is_none()` 门槛）。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    // 默认光标在首行（未折叠行）→ active 高亮正常出现（基线正常态）。
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_some(),
        "聚焦后未折叠行应先渲染光标行高亮"
    );
    // 光标移到 if 块首行（逻辑行 1）并折叠它 → 该行显示折叠底、不显示 active 底（互斥）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(ed.offset_for_line_col(1, 0)..ed.offset_for_line_col(1, 0), cx));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    assert!(
        cx.debug_bounds("ce-fold-row-bg").is_some(),
        "已折叠首行应渲染折叠整行底"
    );
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_none(),
        "光标落在已折叠首行时不应渲染 active 高亮（折叠底优先）"
    );
}

#[gpui::test]
fn active_line_bg_gutter_yields_to_folded_row_bg(cx: &mut TestAppContext) {
    // 折叠优先互斥同样延伸到行号列：光标所在行恰为已折叠首行时，行号格格底显示
    // `ce-gutter-fold-bg`、不显示 `ce-gutter-active-bg`（镜像文本侧
    // `active_line_bg_yields_to_folded_row_bg` 的断言骨架）。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    // 默认光标在首行（未折叠行）→ 行号格 active 高亮正常出现（基线正常态）。
    assert!(
        cx.debug_bounds("ce-gutter-active-bg").is_some(),
        "聚焦后未折叠行应渲染行号格光标行高亮"
    );
    assert!(
        cx.debug_bounds("ce-gutter-fold-bg").is_none(),
        "未折叠行不应渲染折叠行号格底"
    );
    // 光标移到 if 块首行（逻辑行 1）并折叠它 → 该行号格显示折叠底、不显示 active 底。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(ed.offset_for_line_col(1, 0)..ed.offset_for_line_col(1, 0), cx));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    assert!(
        cx.debug_bounds("ce-gutter-fold-bg").is_some(),
        "已折叠首行号格应渲染折叠底"
    );
    assert!(
        cx.debug_bounds("ce-gutter-active-bg").is_none(),
        "光标落在已折叠首行时行号格不应渲染 active 高亮（折叠底优先）"
    );
    assert!(
        cx.debug_bounds("ce-gutter-number-active").is_none(),
        "已折叠首行的行号数字应保持灰显（不挂强调 selector）"
    );
}

#[gpui::test]
fn active_line_bg_suppressed_while_text_selection(cx: &mut TestAppContext) {
    // 核心修复：存在**非坍缩选区**（文字被选中）时光标行整行高亮必须消失，只高亮
    // 选中的字符本身（`build_rows` 的 `active` 加 `selection.is_collapsed()` 守卫）；
    // 选区坍缩回单点光标 → 光标行整行高亮出现。用 `set_selection_range`（同文件
    // 既有手法）先后设非坍缩选区（跨 3 字符）与坍缩光标。
    let text = "aaaa\nbbbb\ncccc";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    // 基线：坍缩光标（head=0 首行）→ 光标行整行高亮出现。
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_some(),
        "基线：坍缩光标时光标行应整行高亮"
    );
    // 非坍缩选区：选中首行 0..3 字符（anchor=0 / head=3）→ 整行高亮消失。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(0..3, cx));
    });
    settle(cx);
    assert!(
        cx.debug_bounds("ce-active-line-bg").is_none(),
        "选中文字（非坍缩选区）时不应再渲染光标行整行高亮"
    );
    // 选区坍缩回单点光标（head=2，仍在首行）→ 光标行整行高亮重新出现。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(2..2, cx));
    });
    settle(cx);
    let bg = cx
        .debug_bounds("ce-active-line-bg")
        .expect("选区坍缩回光标后该行应重新整行高亮");
    assert!(
        (bg.size.height.as_f32() - lh).abs() < 1.0,
        "高亮应铺满整行（高 {} vs 行高 {lh}）",
        bg.size.height.as_f32()
    );
}

#[gpui::test]
fn selection_bg_semi_transparent_keeps_guides_visible(cx: &mut TestAppContext) {
    // 选区底 = **半透明补偿色**：存在非坍缩选区（文字被选中）时，选区像素叠编辑区
    // 底仍复合出目标取色值，但 alpha<1 → 引导竖线（叠层在文字/选区层之下）能透出，
    // 不再被不透明纯色盖死。缺省 Off（`BRACKET_GUIDES_MODE`，2026-11-14 用户真机口径）
    // 下括对彩线默认关、缩进引导线全量回显 → 可见竖线 = 缩进引导线（`ce-indent-guide`，
    // 同样位于文字/选区层之下），用同帧存在性佐证 z 序契约。
    let text = "fn a() {\n    x();\n}";
    let (host, cx) = open(cx, text);
    assert!(
        cx.debug_bounds("ce-indent-guides").is_some(),
        "前置：缩进引导线叠层应渲染"
    );
    let read_sel_alpha = |host: &Entity<Host>, cx: &mut VisualTestContext| -> f32 {
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_sel_and_fold_bg().0.a)
    };
    let set_noncollapsed = |host: &Entity<Host>, cx: &mut VisualTestContext| {
        // 非坍缩选区：选中首行 0..3 字符（选中文字，不等于光标单点）。
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.set_selection_range(0..3, cx));
        });
        settle(cx);
    };
    // 亮：半透明 + 竖线同帧仍在。
    set_noncollapsed(&host, cx);
    let l_a = read_sel_alpha(&host, cx);
    assert!(
        (0.0..1.0).contains(&l_a),
        "亮：选区底应半透明（a={l_a} ∈ (0,1)）"
    );
    assert!(
        cx.debug_bounds("ce-indent-guide").is_some(),
        "亮：选中文字帧缩进引导竖线仍存在（半透明透出契约）"
    );
    // 暗：同样。
    cx.update(|_, cx| ui::theme::Theme::set(ui::theme::ThemeMode::Dark, cx));
    settle(cx);
    set_noncollapsed(&host, cx);
    let d_a = read_sel_alpha(&host, cx);
    assert!(
        (0.0..1.0).contains(&d_a),
        "暗：选区底应半透明（a={d_a} ∈ (0,1)）"
    );
    assert!(
        cx.debug_bounds("ce-indent-guide").is_some(),
        "暗：选中文字帧缩进引导竖线仍存在（半透明透出契约）"
    );
}

#[gpui::test]
fn guides_stay_visible_over_fold_and_active_rows(cx: &mut TestAppContext) {
    // 行底色拆成独立叠层（ruler < row_bg < guides < harea）后：引导竖线在折叠行
    // /光标行的整行底色上仍清晰可见——同帧两者共存、且几何上有 y 重叠（竖线不再被
    // 不透明整行底色吞掉）。缺省 Off（2026-11-14 用户真机口径）下括对彩线默认关、
    // 缩进引导线全量回显 → 可见竖线 = 缩进引导线（`ce-indent-guide`，位于 row_bg 之上
    // 的 guides 层）；代理与重叠断言走 `test_indent_guide_segments_flagged`
    // （`debug_bounds` 不编码 z 序，故用「两者同帧都在 + 竖线段与底色带 y 区间重叠」锁定
    // 该回归）。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}";
    let (host, cx) = open(cx, text);
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    // 任一缩进引导线段的 y 区间与该行底色带 [band.0, band.1) 有交集。
    let guides_overlap =
        |host: &Entity<Host>, cx: &mut VisualTestContext, band: (f32, f32)| -> bool {
            cx.update(|_, cx| {
                let ed = host.read(cx).ed.clone();
                ed.read(cx)
                    .test_indent_guide_segments_flagged(0, 0.0, lh, 1.0, 1200.0, 1000.0, None)
                    .into_iter()
                    .any(|(_, y, h, _)| y < band.1 && y + h > band.0)
            })
        };
    // Phase A：折叠 if 块首行（line 1，未聚焦）→ 折叠首行铺整行底色；外层 fn a 的
    // 缩进引导线仍画 → 底色与竖线同帧共存且 y 重叠。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    let fold_bg = cx
        .debug_bounds("ce-fold-row-bg")
        .expect("已折叠首行应渲染整行底色");
    assert!(
        (fold_bg.size.height.as_f32() - lh).abs() < 1.0,
        "折叠底色高应=行高（{} vs {lh}）",
        fold_bg.size.height.as_f32()
    );
    assert!(
        cx.debug_bounds("ce-indent-guide").is_some(),
        "折叠帧同帧仍应渲染缩进引导竖线"
    );
    let fold_band = (
        fold_bg.origin.y.as_f32(),
        fold_bg.origin.y.as_f32() + fold_bg.size.height.as_f32(),
    );
    assert!(
        guides_overlap(&host, cx, fold_band),
        "缩进引导竖线段应跨过折叠行底色带 {fold_band:?}"
    );
    // Phase B：展开折叠、聚焦并放光标到 line 1（非折叠行）→ 光标行整行高亮与竖线
    // 共存（同样不被吞）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    focus(&host, cx);
    let off1 = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(1, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off1..off1, cx));
    });
    settle(cx);
    let active = cx
        .debug_bounds("ce-active-line-bg")
        .expect("持焦光标行应渲染整行高亮");
    assert!(
        (active.size.height.as_f32() - lh).abs() < 1.0,
        "光标行高亮高应=行高（{} vs {lh}）",
        active.size.height.as_f32()
    );
    assert!(
        cx.debug_bounds("ce-indent-guide").is_some(),
        "光标行帧同帧仍应渲染缩进引导竖线"
    );
    let active_band = (
        active.origin.y.as_f32(),
        active.origin.y.as_f32() + active.size.height.as_f32(),
    );
    assert!(
        guides_overlap(&host, cx, active_band),
        "bracket 竖线段应跨过光标行高亮带 {active_band:?}"
    );
}

#[gpui::test]
fn ruler_infra_renders_but_defaults_off(cx: &mut TestAppContext) {
    // margin guide 默认关闭（EDITOR_RULER_COLUMNS 为空）：叠层容器仍渲染、无竖线子元素；
    // 坐标换算（第 80 列在可视区内应给 Some(x)）保持精确，供用户配置恢复使用。
    let text = "x".repeat(300);
    let (host, cx) = open(cx, &text);
    let (cw, _, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let avail_w = cx.update(|_, cx| host.read(cx).ed.read(cx).test_content_w_px());
    let x = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_ruler_x(80, avail_w))
        .expect("第 80 列在可视区内应可通过单纯换算得到 x");
    assert!((x - (gutter + 80.0 * cw)).abs() < 1.0, "标尺换算 = gutter + col*char_width");
    assert!(
        cx.debug_bounds("ce-rulers").is_some(),
        "标尺叠层容器仍应在渲染树中"
    );
    // 默认列数为空 → 不渲染任何 ce-ruler-line（margin guide 默认隐藏）。
    assert!(
        cx.debug_bounds("ce-ruler-line").is_none(),
        "默认不渲染第 80 列竖线（用户要的是括号标尺）"
    );
}

#[gpui::test]
fn bracket_guides_detected_and_rendered(cx: &mut TestAppContext) {
    // 用户示例：三对跨行花括号 → 三条括号标尺竖线。配对集合（`bracket_pairs`）保留断言；
    // 「渲染存在性」按历史规范 docs/bracket-guide-redesign.md §8.4 改指**新的默认主源叠层**
    // `ce-indent-guides`（bracket 竖线已降级为默认关的可选叠加，其纯函数段测试在别处单独保留）。
    let text = "impl RowData {\n    fn empty() -> Self {\n        Self {\n            a: 1,\n        }\n    }\n}";
    let (host, cx) = open(cx, text);
    let pairs = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_pairs().to_vec());
    // 落地点按 `open_line` 升序（标尺视口二分依赖排序）；配对集合不变；depth = 嵌套 DFS 深度。
    assert_eq!(
        pairs,
        vec![
            crate::editor::fold::BracketPair { open_line: 0, open_col: 13, close_line: 6, close_col: 0, guide_units: 0, guide_body_min_units: Some(4), depth: 0 },
            crate::editor::fold::BracketPair { open_line: 1, open_col: 23, close_line: 5, close_col: 4, guide_units: 4, guide_body_min_units: Some(8), depth: 1 },
            crate::editor::fold::BracketPair { open_line: 2, open_col: 13, close_line: 4, close_col: 8, guide_units: 8, guide_body_min_units: Some(12), depth: 2 },
        ]
    );
    // 缩进引导线叠层确实渲染进树（默认视觉主源）。
    assert!(
        cx.debug_bounds("ce-indent-guides").is_some(),
        "缩进引导线叠层应默认渲染"
    );
}

#[gpui::test]
fn bracket_guide_window_keeps_enclosing_pair_when_viewport_deep(cx: &mut TestAppContext) {
    // 标尺窗口化（Sprint 4a，`BRACKET_GUIDE_WINDOW_LOOKBACK_LINES`）回归：
    // 视口已滚到某外层块的**深处**（open_line 在视口顶上方、但仍在回看窗口内）时，
    // 该块的竖线仍须画出——竖线贯穿视口（高层包装块/长函数体）。若窗口下界误用
    // 视口顶（而非 视口顶−回看），深滚时外层竖线会整段漏画。
    use config::limits::BRACKET_GUIDE_WINDOW_LOOKBACK_LINES as LOOKBACK;
    let mut text = String::new();
    text.push_str("fn outer() {\n"); // line 0
    text.push_str("    println!(\"head\");\n"); // line 1..9
    for _ in 2..10 {
        text.push_str("    \n");
    }
    text.push_str("    {\n"); // line 10
    for _ in 11..40 {
        text.push_str("    \n");
    }
    text.push_str("    }\n"); // line 40
    text.push_str("}\n"); // line 41
    let (host, cx) = open(cx, &text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 段几何行距 = 吸附行距 pitch（sf=1.0 时与生产同式 rhtz 正值变体），非裸 lh。
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let top_vis = 20; // 视口在两层块中间（外层 open=0 上方远处、仍回看窗口内）。
    assert!(
        top_vis < LOOKBACK,
        "本用例的前置：20 < 回看 {LOOKBACK}"
    );
    // 视口内可见竖线段：外层 fn（x≈0）从 21 到底、内层 {（x≈4）从 21 到 39。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            top_vis, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    let outer = segs
        .iter()
        .find(|(x, _, h)| (*x - 0.0 * cw).abs() < 1.0 && *h > (40 - top_vis - 1) as f32 * pitch)
        .expect("视口深处仍应有外层 fn 竖线（贯穿视口）");
    assert!(
        outer.1 < pitch * 2.,
        "外层竖线应贴视口顶（从 open 之后的深处横贯）：y={}",
        outer.1
    );
    let inner = segs
        .iter()
        .find(|(x, _, h)| (*x - 4.0 * cw).abs() < 1.0 && *h > 15.)
        .expect("应有内层 { 竖线");
    // 内层 { 首覆盖行恰在视口顶（ct=top_vis）→ 顶部恰接触该行上缘（y=0，head=0
    // 不越界），线在视口内可见（h>0）。
    assert!(
        inner.1 >= 0. && inner.2 > 0.,
        "内层竖线应在视口内可见：{inner:?}"
    );
}

#[gpui::test]
fn bracket_guide_segments_span_each_pair(cx: &mut TestAppContext) {
    use config::layout::{
        BRACKET_GUIDE_CLOSE_TAIL_LINES as TAIL, BRACKET_GUIDE_OPEN_HEAD_LINES as HEAD,
    };
    // 与用户样例同构。注意 spans：2026-11-14 第 4 片对齐 VSCode——竖线从**开行**含起，末行
    // 按「闭括号前有无文本」决定含/不含（本例三条闭行都是行首独占 `}` → 不含闭行）。
    let text = "impl RowData {\n    fn empty() -> Self {\n        Self {\n            a: 1,\n        }\n    }\n}";
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 段几何行距 = 吸附行距 pitch（sf=1.0 时与生产同式 rhtz 正值变体），非裸 lh。
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let harea_w = 1200.0;
    let view_h = 1000.0;
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, harea_w, view_h, config::layout::BracketGuidesMode::All,
        )
    });
    // 三条竖线：x = 块首行缩进列 0/4/8；跨度 [开行, 闭行)（闭行独占 `}` 不含闭行）。
    assert_eq!(segs.len(), 3, "三对跨行花括号 → 三条竖线");
    // 外层 impl 块：x≈0cw，y=(0+HEAD)pitch 起、高 (6−HEAD+TAIL)pitch（行 0..5 + 尾巴）。
    let impl_guide = segs
        .iter()
        .find(|(_, y, h)| {
            (*y - (0.0 + HEAD) * pitch).abs() < 0.5
                && (*h - (6.0 - HEAD + TAIL) * pitch).abs() < 0.5
        })
        .expect("应有 impl 块竖线");
    assert!(
        (impl_guide.0 - 0.0 * cw).abs() < 1.0,
        "外层竖线应在块首列 0×字宽，实际 {}",
        impl_guide.0
    );
    // Self 块：x≈8cw，y=(2+HEAD)pitch 起、高 (2−HEAD+TAIL)pitch（行 2..3 + 尾巴）。
    let self_guide = segs
        .iter()
        .find(|(_, y, h)| {
            (*y - (2.0 + HEAD) * pitch).abs() < 0.5
                && (*h - (2.0 - HEAD + TAIL) * pitch).abs() < 0.5
        })
        .expect("应有 Self 块竖线");
    assert!(
        (self_guide.0 - 8.0 * cw).abs() < 1.0,
        "内层竖线应在块首列 8×字宽，实际 {}",
        self_guide.0
    );
}

#[gpui::test]
fn bracket_guide_overlapping_same_column_merged(cx: &mut TestAppContext) {
    use config::layout::{
        BRACKET_GUIDE_CLOSE_TAIL_LINES as TAIL, BRACKET_GUIDE_OPEN_HEAD_LINES as HEAD,
    };
    // 同列（缩进 0）嵌套的两个块：外层 fn a 与内层 `{` 同列、**异 depth**——2026-11-14
    // 起仅同 depth 合并（VSCode 按 depth%3 取色，异 depth 各成段），故此处应画两根。
    let text = "fn a() {\n{\n    x();\n}\n}";
    let (host, cx) = open(cx, text);
    let (cw, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 段几何行距 = 吸附行距 pitch（sf=1.0 时与生产同式 rhtz 正值变体），非裸 lh。
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    // 两根（fn a 的 [0,4) 与内层 `{` 的 [1,3)）同列（x=0）、异 depth → 各自成段；同列
    // 不合并的语义由本用例锁死（depth 合并见 colored/depth 用例）。
    assert_eq!(segs.len(), 2, "同列异 depth 竖线应各自成段（不合并）");
    // 外层 depth0：行 0..3（+ 端点半行微调；闭 `}` 独占 → 不含闭行）。
    let outer = segs
        .iter()
        .find(|(x, y, h)| {
            (x / cw).round() as i64 == 0
                && (*y - (0.0 + HEAD) * pitch).abs() < 0.5
                && (*h - (4.0 - HEAD + TAIL) * pitch).abs() < 0.5
        })
        .expect("应有外层 fn a 竖线（[0,4) + 端点半行）");
    assert!((outer.0 - 0.0 * cw).abs() < 1.0, "外层竖线应在列 0");
    // 内层 depth1：行 1..2（+ 端点半行微调；闭 `}` 独占 → 不含闭行）。
    let inner = segs
        .iter()
        .find(|(x, y, h)| {
            (x / cw).round() as i64 == 0
                && (*y - (1.0 + HEAD) * pitch).abs() < 0.5
                && (*h - (2.0 - HEAD + TAIL) * pitch).abs() < 0.5
        })
        .expect("应有内层 `{` 竖线（[1,3) + 端点半行）");
    assert!(
        (inner.0 - 0.0 * cw).abs() < 1.0,
        "内层竖线也应在列 0（同列异 depth 各自成段）"
    );
}

/// 复现 `target/guidefix.rs`（gitignored 夹具，故意搞乱括号）前三处用户反馈——**C4 定案后的
/// 预期断言**（2026-11-14 重写：原「现状快照」断言旧 LIFO 的 col8 伪标尺，按设计稿 §6 取反）：
/// mega 8 开不配对 -> col8 消失；ifx1 配对 -> col4 出现；z1 前是 col4 真标尺。夹具抄自该文件
/// 第 1-16 行（行内多括号 mega 行、错缩进、未配对全保留，行号对准）；第 17 行起的合法函数独立
/// 配对、不会再闭合本区域残留栈，故截断到 16 行与本文件整篇在本区域逐位一致。
#[gpui::test]
fn bracket_guide_repro_guidefix_fixture(cx: &mut TestAppContext) {
    // 夹具与 `guidefix_fixture_text()` 逐字节同（该 16 行内联 == 共享常量，直接用共享源）。
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 段几何行距 = 吸附行距 pitch（sf=1.0 时与生产同式 rhtz 正值变体），非裸 lh。
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    // 全部配对（17 行起的合法块独立配对，故视口内配对 open_line 只可能 ≤15）。
    let pairs = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_pairs().to_vec());
    let near: Vec<_> = pairs.iter().filter(|p| p.open_line <= 15).copied().collect();
    eprintln!("REPRO pairs (open_line open_col close_line guide_units):");
    for p in &near {
        eprintln!("  {p:?}");
    }
    // 实际画出的竖线段（HEAD=TAIL=0、sf=1、hscroll=0 → col=round(x/cw)，行区间可反解）。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 2000.0, 4000.0, config::layout::BracketGuidesMode::All,
        )
    });
    eprintln!("REPRO segments (col, rows0idx=[ct,cb), rows1idx=[ct+1,cb]):");
    let fmt = |x: f32, y: f32, h: f32| {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ct + (h / pitch).round() as i64;
        format!("col={col} rows0idx=[{ct},{cb}) → 1idx=[{},{}]", ct + 1, cb)
    };
    for (x, y, h) in &segs {
        eprintln!("  {}", fmt(*x, *y, *h));
    }

    // C1：line4(mega) 与 line15(t2;) 之间「不该出现」的标尺（col8 合并段）**整体消失**——
    // C4 下 mega 8 开（缩进 8 层）永不配对。
    let spurious = segs.iter().any(|(x, _, _)| (x / cw).round() as i64 == 8);
    eprintln!("C1 spurious col8 1idx[5,15): present={spurious}");
    assert!(
        !spurious,
        "C4：line4 mega 行 8 个未闭 `{{` 永不配对 → col8 伪标尺整体消失"
    );

    // C2：line3 `if x1 == 1 {`（缩进 4）与 line13 缩进 4 的 `}` 配对 → col4 标尺出现，
    // 始于 1idx 行 4（行3..5 之间确有标尺，贯穿后续）。
    let has_ifx1_pair = near.iter().any(|p| p.open_line == 2 && p.guide_units == 4);
    let col4_in_gap = segs.iter().any(|(x, y, h)| {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ct + (h / pitch).round() as i64;
        col == 4 && ct <= 3 && 3 < cb // 覆盖 0idx 行 3（=1idx 4，行3..5 之间）
    });
    eprintln!(
        "C2 if-x1 pair open_line=2: present={has_ifx1_pair}; col4 guide at 1idx 行4: present={col4_in_gap}"
    );
    assert!(has_ifx1_pair, "C4：if x1 的 `{{` 应与缩进 4 层 `}}` 配对");
    assert!(col4_in_gap, "C4：row3..5 之间应有 col4 竖线（始于行 4）");

    // C3：line13 z1 前面是 col4 真标尺，且无 col8 伪标尺。
    let col8_covers_13 = segs.iter().any(|(x, y, h)| {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ct + (h / pitch).round() as i64;
        col == 8 && ct <= 12 && 12 < cb // 覆盖 0idx 行 12（=1idx 13）
    });
    let col4_covers_13 = segs.iter().any(|(x, y, h)| {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ct + (h / pitch).round() as i64;
        col == 4 && ct <= 12 && 12 < cb
    });
    eprintln!("C3 row13 z1 前面：col8 伪标尺={col8_covers_13}, col4 真标尺={col4_covers_13}");
    assert!(!col8_covers_13, "C4：row13 z1 前不应再有 col8 伪标尺");
    assert!(col4_covers_13, "C4：row13 z1 前应有 col4 真标尺");
}

/// C4 新测试共用的 fixture 文本（`target/guidefix.rs` 前 16 行，1-16 行；mega 行/错缩进/
/// 未配对全保留，行号对齐）。
fn guidefix_fixture_text() -> &'static str {
    "\
fn a() {
    let x = 1;
    if x1 == 1 {
        t1();fn a() {y();fn a() {y();fn a() {y();fn a() {y();fn a() {y();fn a() {y();fn a() {y();fn a() {
    let x2 = 1;
    if x == 1 {
        y();
        z();
    }
    w();
}

        z1();
    }
    t2();
}
"
}

/// `target/guidefix2.rs` 的真实文本（braced vs chained 双态，含中文注释；与
/// `indent_guides_active_open_requires_block_opener` 同源，块体模型对拍/真值共用）。
fn guidefix2_fixture_text() -> &'static str {
    r#"impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 启动首帧墙钟：首次 render 时补记 firstframe 段并打印 [STARTUP] 汇总
        // （VUICK_STARTUP_DIAG=1 门控；未开启单次 var_os 检查即返回）。
        base::startup::summarize();
        let theme = Theme::global(cx);
        // 与原组件库 Root 一致：以正文缺省字号为 rem 基准（本项目视图全走 px，供保险）。
        window.set_rem_size(theme.typography.default_body_size);
        div()
            .id("ui-root")
            .debug_selector(|| "ui-root".into())
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::on_action_tab))
            .on_action(cx.listener(Self::on_action_tab_prev))
            .relative()
            .size_full()
            // 根层不铺不透明底色，最终底色由 EditorApp 的 Mica 半透明窗口底提供。
            .bg(gpui::transparent_black())
            .text_color(theme.colors.fg)
            .child(self.view.clone())
    }
}"#
}

/// C4 视图三 case 之一：mega 8 开不配对 → col8 伪标尺整体消失；ifx1 配对 → col4 段出现。
/// 段集 = col0 [1idx2,10) + col4 [1idx4,13)；行 15/16（1idx）无任何段。
#[gpui::test]
fn guidefix_col8_fake_gone_col4_present(cx: &mut TestAppContext) {
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 2000.0, 4000.0, config::layout::BracketGuidesMode::All,
        )
    });
    // 归一化 (列, 0idx 顶部行 ct, 0idx 开区间底 cb)。
    let norm: Vec<(i64, i64, i64)> = segs
        .iter()
        .map(|(x, y, h)| {
            (
                (x / cw).round() as i64,
                (y / pitch).round() as i64,
                ((y + h) / pitch).round() as i64,
            )
        })
        .collect();
    // ① col8 完全消失（mega 8 开永不配对）。
    assert!(!norm.iter().any(|(c, _, _)| *c == 8), "col8 伪标尺应整体消失: {norm:?}");
    // ② col0（fn a）＝0idx[0,10) ＝ 1idx[1,10)（2026-11-14 第 4 片：含开行，闭 `}` 独占
    // → 不含闭行）。
    assert!(
        norm.iter().any(|(c, ct, cb)| *c == 0 && *ct == 0 && *cb == 10),
        "应有 col0 段 1idx[1,10): {norm:?}"
    );
    // ③ col4（ifx1）＝0idx[2,13) ＝ 1idx[3,13)（含开行，闭 `}` 独占 → 不含闭行）。
    assert!(
        norm.iter().any(|(c, ct, cb)| *c == 4 && *ct == 2 && *cb == 13),
        "应有 col4 段 1idx[3,13): {norm:?}"
    );
    // 行 15/16（1idx，0idx 14/15）无任何段：两段 cb≤13 <14。
    assert!(
        !norm.iter().any(|(_, _, cb)| *cb > 13),
        "行 15/16 不应有段经过: {norm:?}"
    );
}

/// C4 列计算：体内「首非空白为 `} ) ]`」的行被 inner_min 排除——否则该 `}` 行（缩进 0）
/// 会把 inner_min 拖到 0、c 被拖到 1。断言 C 块竖线画在 4 列而非 1 列。
#[gpui::test]
fn column_min_inner_excludes_closer(cx: &mut TestAppContext) {
    // A=(0,4) 缩进0；B=(1,2) 缩进4；C=(3,6) 缩进4，体内行 4 是缩进 0 的孤立 `}`。
    let text = "\
fn a() {
    {
    }
    if x {
}
    y();
    }
}
";
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    let cols: Vec<i64> = segs.iter().map(|(x, _, _)| (x / cw).round() as i64).collect();
    assert!(cols.contains(&4), "C 块（体内含右花括号行）竖线应在 4 列: {cols:?}");
    assert!(!cols.contains(&1), "体内右花括号行不应把列拖到 1: {cols:?}");
}

#[gpui::test]
fn guide_click_highlights_pair_and_elsewhere_clears(cx: &mut TestAppContext) {
    // 语义（用户确认，块体模型 2026-11-14 用户实测）：点体内某行 / 开行 → active 高亮 =
    // 该行关联**最内层**括号块的**体**（由光标派生、随光标跟随）；点非块内行（如顶层）→
    // 无高亮。命中断言：行 3 ∈ Self 块体 [3,4)、行 2 = Self 开行 → 同为 Self 块体；
    // 行 7 = 顶层 fn 行 → None。
    // 列演算：Self 体 = [open+1, close) = [3,4)；c = min(开列 units=13, 闭列 units=8,
    // 体内 min 非闭缩进+1 = 12+1=13) = 8 → group = (8, 3, 4)。
    let text = "impl RowData {\n    fn empty() -> Self {\n        Self {\n            a: 1,\n        }\n    }\n}\nfn other() {}";
    let (host, cx) = open(cx, text);
    let (lh, gutter) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx).test_metrics();
        (ed.1.max(1.), ed.2)
    });
    let mods = Modifiers::default();
    // 点体内（行 3 中部，x 取 gutter+10px → 文本区）。
    let y = px(lh * 3.5);
    let x = px(gutter + 10.);
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    // 点亮 Self 块体。
    let lit = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
    assert_eq!(lit, Some((8, 3, 4)), "点行 3 应点亮 Self 块体 (col8, [3,4))");
    // 点开行（行 2 = `Self {` 开行）→ 同样点亮 Self 块体（不是外层 fn）。
    let y2 = px(lh * 2.5);
    cx.simulate_mouse_move(point(x, y2), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y2), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y2), MouseButton::Left, mods);
    let lit = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
    assert_eq!(lit, Some((8, 3, 4)), "点开行 2 应点亮 Self 块体 (col8, [3,4))，非外层 fn");
    // 点顶层行 7 → 无高亮。
    let y7 = px(lh * 7.5);
    cx.simulate_mouse_move(point(x, y7), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y7), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y7), MouseButton::Left, mods);
    let lit = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
    assert_eq!(lit, None, "点顶层行 7 应无高亮");
}

// ---------------------------------------------------------------------------
// §8 缩进引导线（indentation guides）为视觉主源：主源算法 / 空行续线 / 折叠 /
// 横滚 / active 列 / 叠层默认关
// ---------------------------------------------------------------------------

/// §8.2 预期表（is=4，行号 1 基，c1=0-based 列0、c5=0-based 列4）逐行画列集：
/// 1..16 → 空 / c1 / c1 / c1+c5 / c1 / c1 / c1+c5 / c1+c5 / c1 / c1 / 空 /
/// 空行续 c1 / c1+c5(孤线) / c1 / c1 / 空。段化后按 (列=round(x/cw), 1idx 行区间)
/// 反解每 1idx 行的画列集，与预期表逐行对表。
#[gpui::test]
fn indent_guides_guidefix_table(cx: &mut TestAppContext) {
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    // 1idx 行 → 画列（0-based col）：由段的 0idx 行区间 [ct, cb) 反解。
    let mut rows: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (x, y, h) in &segs {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ((y + h) / pitch).round() as i64;
        for r in ct..cb {
            let r1 = (r + 1) as usize;
            rows.entry(r1).or_default().push(col as usize);
        }
    }
    // 预期（1idx 行 → 0-based 画列集，升序）；`‑` 表示该行无任何引导线。
    let expected: &[(usize, &[usize])] = &[
        (1, &[]),
        (2, &[0]),
        (3, &[0]),
        (4, &[0, 4]),
        (5, &[0]),
        (6, &[0]),
        (7, &[0, 4]),
        (8, &[0, 4]),
        (9, &[0]),
        (10, &[0]),
        (11, &[]),
        (12, &[0]),
        (13, &[0, 4]),
        (14, &[0]),
        (15, &[0]),
        (16, &[]),
    ];
    for (r1, want) in expected {
        let got = rows.get(r1).cloned().unwrap_or_default();
        assert_eq!(got.as_slice(), *want, "1idx 行 {r1} 画列与 §8.2 预期表不符");
    }
    // 无列行（1/11/16）与 has-col 行的总集 = 全 16 行（无漏）；无列行不在 `rows` 内是
    // 正常（该行没有引导线），由上一循环缺省空集断言兜底。
    let covered: std::collections::BTreeSet<usize> = expected.iter().map(|(r, _)| *r).collect();
    for r1 in &covered {
        assert!(
            rows.contains_key(r1) || expected.iter().any(|(r, c)| r == r1 && c.is_empty()),
            "1idx 行 {r1} 应对表覆盖（有列或显式空）"
        );
    }
}

/// 缩进引导线 `indent_of` 改走 `Buffer::line_prefix_info`（行首前缀扫描、不物化整行）
/// 后语义与 `leading_indent` 对齐：Tab=4 单位、空格=1、CRLF 行尾 CR 不计入、空/纯空白
/// 行续线。夹具 CRLF + Tab + 混合空白：
/// 0 `fn a() {`(0) / 1 `\tx();`(4→c1) / 2 ` \ty();`(5→c1+c5) /
/// 3 纯空白 `\r`(续线 A=5,B=4,A>B→级2→c1+c5) / 4 `    z();`(4→c1) / 5 `}`(0)。
#[gpui::test]
fn indent_guides_prefix_info_matches_tabs_spaces_crlf_blank(cx: &mut TestAppContext) {
    let text = "fn a() {\r\n\tx();\r\n \ty();\r\n\r\n    z();\r\n}\r\n";
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    let mut rows: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (x, y, h) in &segs {
        let col = (x / cw).round() as usize;
        let ct = (y / pitch).round() as i64;
        let cb = ((y + h) / pitch).round() as i64;
        for r in ct..cb {
            rows.entry(r as usize).or_default().push(col);
        }
    }
    let expected: &[(usize, &[usize])] = &[
        (0, &[]),
        (1, &[0]),
        (2, &[0, 4]),
        (3, &[0, 4]),
        (4, &[0]),
        (5, &[]),
    ];
    for (r, want) in expected {
        let got = rows.get(r).cloned().unwrap_or_default();
        assert_eq!(got.as_slice(), *want, "CRLF/Tab/空白行 {r} 画列应与 leading_indent 口径一致");
    }
}

/// §8.2 空行续线：fixture 空行（0idx 11 = 1idx 12）按可视序 A=上一非空(0idx10 `}` indent0)、
/// B=下一非空(0idx12 z1 indent8)、A<B → 1+⌊0/4⌋=1 → 只续 **c1（col0）**；c5 不续。
/// 且该 col0 段把空行两侧贯通（行 11..16(0idx) 之间连续标尺）。
#[gpui::test]
fn indent_guides_blank_continuation(cx: &mut TestAppContext) {
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    // 空行（1idx 12 = 0idx 11）被某段 col0 覆盖（跨空行续线）。
    assert!(
        segs.iter().any(|(x, y, h)| {
            let col = (x / cw).round() as i64;
            let ct = (y / pitch).round() as i64;
            let cb = ((y + h) / pitch).round() as i64;
            col == 0 && ct <= 11 && 11 < cb
        }),
        "空行 1idx 12 应被 col0 续线覆盖: {segs:?}"
    );
    // 空行不产 c5（A=0,B=8 → 级数 1 → 只 c1）：无 col4 段经过 0idx 11。
    assert!(
        !segs.iter().any(|(x, y, h)| {
            let col = (x / cw).round() as i64;
            let ct = (y / pitch).round() as i64;
            let cb = ((y + h) / pitch).round() as i64;
            col == 4 && ct <= 11 && 11 < cb
        }),
        "空行只续 c1，不应给 c5: {segs:?}"
    );
    // 贯通：col0 存在覆盖 0idx [10,15) 的段（空行把 11..16 前后连通）。
    assert!(
        segs.iter().any(|(x, y, h)| {
            let col = (x / cw).round() as i64;
            let ct = (y / pitch).round() as i64;
            let cb = ((y + h) / pitch).round() as i64;
            col == 0 && ct <= 11 && 15 <= cb
        }),
        "col0 应贯通空行两侧（0idx 11..16）: {segs:?}"
    );
}

/// 评审 NIT guard：长纯空白段（≥500 连续空行）的空行邻居取值在改为「上一游标 + 下一
/// 惰性预取（只前进不回头）」后，逐行画列须与「无界扫 `(0..v).rev()` / `(v+1)..vcount`」
/// 参考**逐位一致**——证明复杂度优化（O(V×N)→O(V)）不改行为。
#[gpui::test]
fn indent_guides_blank_continuation_long_blank_run_matches_reference(cx: &mut TestAppContext) {
    use crate::editor::fold::{blank_guide_level, indent_guide_level};
    use config::layout::INDENT_GUIDE_INDENT_SIZE as IS;
    // 0idx 0：`a();` 缩进 4；接着 500 个空行（0idx 1..=500）；0idx 501：`b();` 缩进 8。
    let mut text = String::from("    a();\n");
    for _ in 0..500 {
        text.push('\n');
    }
    text.push_str("        b();\n");
    let (host, cx) = open(cx, &text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    // 视口足够大到覆盖全部 503 行（含尾部幻影空行）。
    let view_h = lh * 8000.0;
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, view_h)
    });
    let mut rows: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (x, y, h) in &segs {
        let col = (x / cw).round() as i64;
        let ct = (y / pitch).round() as i64;
        let cb = ((y + h) / pitch).round() as i64;
        for r in ct..cb {
            rows.entry(r as usize).or_default().push(col as usize);
        }
    }
    // 参考（旧无界扫语义）：仅 0 与 501 非空，其余为空 → A=4、B=8、A<B → 级数 2。
    let indent_of = |logical: usize| -> Option<i32> {
        match logical {
            0 => Some(4),
            501 => Some(8),
            _ => None, // 500 空行 + 尾幻影行。
        }
    };
    let rows_total = 503usize;
    for v in 0..rows_total {
        let want: Vec<usize> = match indent_of(v) {
            Some(i) => (1..=indent_guide_level(i as usize, IS) as usize)
                .map(|l| (l - 1) * IS)
                .collect(),
            None => {
                let prev = (0..v).rev().find_map(|w| indent_of(w));
                let next = ((v + 1)..rows_total).find_map(|w| indent_of(w));
                let lvl = blank_guide_level(prev, next, IS as i32) as usize;
                (1..=lvl).map(|l| (l - 1) * IS).collect()
            }
        };
        let got = rows.get(&v).cloned().unwrap_or_default();
        assert_eq!(got, want, "0idx 行 {v}（长空行段）画列应与无界扫参考一致");
    }
    // 形状断言：500 空行段 c1+c5 贯通（A<B → 级数 2），非散列。
    assert!(
        rows.get(&250).map(|c| c.as_slice()) == Some(&[0, 4usize][..]),
        "空行中段应同画 c1+c5: {:?}",
        rows.get(&250)
    );
}

/// 折叠感知（历史规范 docs/bracket-guide-redesign.md §8.3；终稿 active 体口径见
/// editing.rs active_pair / active_guide_group doc）：折叠一块后——
/// ① 折叠体内行不出现在可视序 → 其缩进级竖线整体消失（本应画 c5 的体内行无任何线）；
/// ② 折叠**头行**照常渲染、照常画自家引导线（col0）；
/// ③ 空行恰在折叠边界处 → 上一/下一非空**可视**行（fold 展开态）取 A/B 续线；
/// ④ 展开折叠 → c5 恢复（折叠只是视觉压缩，不改缩进）。
#[gpui::test]
fn indent_guides_fold_suppresses_interior(cx: &mut TestAppContext) {
    // 0idx：0 fn a(缩进0)、1 if x(4)、2 y(8)、3 }(4)、4 空行、5 w(4)、6 }(0)。
    let text = "\
fn a() {
    if x {
        y();
    }

    w();
}
";
    let (host, cx) = open(cx, text);
    // 折叠 if 块（首行 1，隐藏体 `(1,end)`——行 2 隐藏；end=3 行可见）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    // 折叠后可视序：v0=行0、v1=行1(头)、v2=行3(})、v3=行4(空行)、v4=行5(w)、v5=行6(})。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    // ① 折叠体内（行 2 y() 缩进 8 本应画 c5）不出现在可视序 → 无任何 col4 段。
    assert!(
        !segs.iter().any(|(x, _, _)| (x / cw).round() as i64 == 4),
        "折叠体内行不产引导线（col4 整体消失）: {segs:?}"
    );
    // ② 折叠头行（v1 = 行1 缩进 4）照常画 col0。
    assert!(
        segs.iter().any(|(x, y, h)| {
            let col = (x / cw).round() as i64;
            let ct = (y / pitch).round() as i64;
            let cb = ((y + h) / pitch).round() as i64;
            col == 0 && ct <= 1 && 1 < cb
        }),
        "折叠头行应画自家 col0: {segs:?}"
    );
    // ③ 空行（v3 = 0idx 4）在折叠边界处：可视邻居 A=v2(行3 `}` 缩进4)、B=v4(行5 缩进4)、
    //    A==B → ⌈4/4⌉=1 → 续 col0（经空行）。
    assert!(
        segs.iter().any(|(x, y, h)| {
            let col = (x / cw).round() as i64;
            let ct = (y / pitch).round() as i64;
            let cb = ((y + h) / pitch).round() as i64;
            col == 0 && ct <= 3 && 3 < cb
        }),
        "折叠边界空行按可视邻居续 col0: {segs:?}"
    );
    // ④ 展开 → col4 恢复。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(1));
    });
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |_, cx| cx.notify());
    });
    settle(cx);
    let segs2 = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    assert!(
        segs2.iter().any(|(x, _, _)| (x / cw).round() as i64 == 4),
        "展开折叠后 col4 引导线应恢复: {segs2:?}"
    );
}

/// §8.1/§8.6 横滚与裁剪：x = g·cw − hscroll（同 bracket 段公式）。
/// ① 横滚 2 格 → c5 平移到 (4−2)·cw、c1(col0) 的 x<0 → 整列裁剪；② 深缩进行列
/// 超出可视宽 harea_w → 超宽列裁剪（不越界画）。
#[gpui::test]
fn indent_guides_hscroll_moves_and_clips(cx: &mut TestAppContext) {
    // 行0 缩进 4（式画 col0）、行1 缩进 12（画 col0+col4+col8）。
    let text = "    x();\n            y();";
    let (host, cx) = open(cx, text);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    // 基线（hscroll=0、宽视口）：col0/col4/col8 均画。
    let base = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    let base_cols: std::collections::BTreeSet<i64> =
        base.iter().map(|(x, _, _)| (x / cw).round() as i64).collect();
    assert!(
        base_cols.contains(&0) && base_cols.contains(&4) && base_cols.contains(&8),
        "基线应画 col0/4/8: {base_cols:?}"
    );
    // 横滚 2 格 → 列 x = g·cw − 2cw（归一化 col=round(x/cw) 随之整体左移 2，故按 x 断言）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_hscroll(2));
    });
    let moved = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_indent_guide_segments(0, 0.0, lh, 1.0, 2000.0, 4000.0)
    });
    // g=0（c1）→ x=0−2cw=−2cw<0 → 整列裁剪。
    assert!(
        !moved.iter().any(|(x, _, _)| (x / cw).round() as i64 == 0),
        "横滚后 c1 x<0 应整列裁剪: {moved:?}"
    );
    // g=4（c5）→ x=4cw−2cw=2cw。
    assert!(
        moved.iter().any(|(x, _, _)| (*x - 2.0 * cw).abs() < 1.0),
        "c5 应平移到 (4−2)·cw=2cw: {moved:?}"
    );
    // g=8（c9）→ x=8cw−2cw=6cw。
    assert!(
        moved.iter().any(|(x, _, _)| (*x - 6.0 * cw).abs() < 1.0),
        "c9 应平移到 (8−2)·cw=6cw: {moved:?}"
    );
    // 窄视口 harea_w=5.1cw：g=8 x=6cw > 5.1cw → 超宽裁剪；g=4 x=2cw 仍画。
    let clipped = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx)
            .test_indent_guide_segments(0, 0.0, lh, 1.0, 5.1 * cw, 1000.0)
    });
    assert!(
        !clipped.iter().any(|(x, _, _)| (*x - 6.0 * cw).abs() < 1.0),
        "超可视宽的列应裁剪: {clipped:?}"
    );
    assert!(
        clipped.iter().any(|(x, _, _)| (*x - 2.0 * cw).abs() < 1.0),
        "可视宽内列应保留: {clipped:?}"
    );
}

/// active 视觉（**块体模型**，2026-11-14 用户实测唯一真值；替代旧「最内层块内容带」/
/// 纯缩进组）：点 0idx 行 7（guidefix `z();`）→ 关联括对 = 严格含 7 的最内块 `if x==1`
/// （open 5 / close 8，depth 最大）→ 体 `[visual(5)+1, visual(8))` = [6,8)、列 = 引导列 4
/// → group = (4, 6, 8)。不看光标行自身缩进（除以块体为准）。
#[gpui::test]
fn indent_guides_active_column_on_grid(cx: &mut TestAppContext) {
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    // 点 0idx 行 7（z();）中部（文本区，不碰 gutter）。
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1).max(1.);
    let gutter = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().2);
    let mods = Modifiers::default();
    let y = px(lh * 7.5);
    let x = px(gutter + 10.);
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    let group = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
    assert_eq!(
        group,
        Some((4, 6, 8)),
        "点 0idx 行 7 → 块体模型：if x==1 块体 [6,8)（z(); 所在最内块体）"
    );
}

/// 主源叠层（历史规范 docs/bracket-guide-redesign.md §8.5 item 7）= `ce-indent-guides`
/// 默认渲染；bracket 竖线叠层默认 **Off**
/// （`BRACKET_GUIDES_MODE = BracketGuidesMode::Off`，2026-11-14 用户真机口径：彩色
/// 「全部括对竖线」默认关掉，消除其盖住缩进 active 高亮造成的错乱）：光标进入括对体 →
/// `ce-bracket-guides` 竖线层不渲染、只留横向钩线层 `ce-bracket-hooks`
/// （bracketPairsHorizontal='active'），灰缩进线全量回显。结构化段数据 / Active/All 让位
/// 表 / 钩线断言见 `bracket_guides_active_mode_only_active_pair_renders` /
/// `bracket_guides_mode_all_toggle`。
#[gpui::test]
fn indentation_guides_detected_and_bracket_overlay_off_by_default(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if b == 2 {\n        x1();\n        x2();\n    }\n    let c = 3;\n}";
    let (host, cx) = open(cx, text);
    assert!(
        cx.debug_bounds("ce-indent-guides").is_some(),
        "缩进引导线叠层应默认渲染"
    );
    assert!(
        cx.debug_bounds("ce-bracket-guides").is_none(),
        "缺省 Off：bracket 竖线叠层应不渲染（彩线默认关，错乱根因已消除）"
    );
    // 缺省 Off：光标进 if 体 → 竖线层仍不渲染；钩线层恒挂（if 开行钩线在）；
    // 灰缩进线全量回显。
    focus(&host, cx);
    set_caret_row_col(&host, cx, 2, 5); // 光标在 if 体 x1() 行 → active = if。
    assert!(
        cx.debug_bounds("ce-bracket-guides").is_none(),
        "Off：active 括对也不产彩色竖线（只留钩线）"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hooks").is_some(),
        "Off：钩线层仍应渲染"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hook-open").is_some(),
        "Off：active 括对开行钩线应渲染（bracketPairsHorizontal 保留）"
    );
    assert!(
        cx.debug_bounds("ce-indent-guide").is_some(),
        "灰缩进线全量回显（Off 不受任何括对抑制）"
    );
}

/// Active 模式（中间态/对比，`BRACKET_GUIDES_MODE` 翻转即启用）：仅活动括对产彩色竖线 +
/// 钩线、其它括对不产线；非 active 括对列灰缩进
/// 保留（VSCode `bracketPairs:'active'`）。夹具 `fn main(){ if b==2{ x1(); x2(); }
/// let c=3; }`：
/// - fn 括对（row0..row6，depth0，引导列 0）；
/// - if 括对（row1..row4，depth1，引导列 4；`}` 独占 → 竖线 [1,4) 不含闭行）。
/// 光标在 if 体（row2 x1()）→ active = if。断言**只一条** active 段（col4、depth1、
/// active=true、行 [1,4)）+ if 开行底边钩线 + 让位表只含 if 括对（fn 括对列 0 灰缩进保留）。
#[gpui::test]
fn bracket_guides_active_mode_only_active_pair_renders(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if b == 2 {\n        x1();\n        x2();\n    }\n    let c = 3;\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    set_caret_row_col(&host, cx, 2, 5); // 光标在 if 体 → active = if（open1/close4）。
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let (segs, suppress) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_bracket_guide_segments_flagged(
                0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::Active,
            ),
            ed.test_bracket_guide_suppress(
                0, 1000.0, lh, config::layout::BracketGuidesMode::Active,
            ),
        )
    });
    // 只一条 active 段：col4、depth1、行 [1,4)（`}` 独占不含闭行）。fn 括对不产线。
    assert_eq!(segs.len(), 1, "Active 模式应只产 active 括对一条竖线：{segs:?}");
    let (x, y, h, depth, hl) = segs[0];
    assert!(
        (x / cw).round() as i64 == 4
            && (y / pitch).round() as i64 == 1
            && (h / pitch).round() as i64 == 3,
        "if 竖线应 col4、行[1,4)、高3行：({x},{y},{h})"
    );
    assert_eq!(depth, 1, "if 括对 depth=1");
    assert!(hl, "Active 模式产出的段应为 active=true");
    // 让位表只含 if 括对行 × 引导列（fn 括对列 0 不在表 → 其灰缩进线保留、与 active 共存）。
    assert_eq!(
        suppress,
        vec![(1usize, 4usize), (2, 4), (3, 4), (4, 4)],
        "Active 让位表只含 active 括对行 × 引导列：{suppress:?}"
    );
    // 钩线：开列（13）> 引导列（4）→ 开行底边横段；闭列（4）== 引导列（4）→ 无闭行横段。
    assert!(
        cx.debug_bounds("ce-bracket-hook-open").is_some(),
        "Active 模式（有 active 括对）应画开行钩线"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hook-close").is_none(),
        "闭列 == 引导列时不画闭行钩线"
    );
}

/// All 模式（VSCode `bracketPairs:'always'`）：同夹具下 fn 括对（col0）与 if 括对（col4）
/// 全部产线（现行为）——与 Active 模式互补验证可切换。
#[gpui::test]
fn bracket_guides_mode_all_toggle(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if b == 2 {\n        x1();\n        x2();\n    }\n    let c = 3;\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    set_caret_row_col(&host, cx, 2, 5); // 光标在 if 体 → active = if。
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments_flagged(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    // 两条竖线：fn 括对 col0 depth0 + if 括对 col4 depth1（全部产线 → All 语义）。
    let norm: Vec<(i64, usize)> = segs.iter().map(|(x, _, _, d, _)| ((x / cw).round() as i64, *d)).collect();
    assert_eq!(segs.len(), 2, "All 模式应全部括对产线：{norm:?}");
    assert!(norm.contains(&(0, 0)), "fn 括对段应在 col0/depth0：{norm:?}");
    assert!(norm.contains(&(4, 1)), "if 括对段应在 col4/depth1：{norm:?}");
}

/// B2 回归：拖选改「帧级合并」（`on_mouse_move` 只记最新拖点、每帧 `render` 开头
/// `flush_pending_drag` 落地）后，选区语义与旧「逐事件同步更新」逐位一致——
/// ① 逐帧拖到目标位的命中与**直接单击同点**一致；② 快速「连续移动 + 抬起」跨帧时，
/// mouseup 落地最后一次拖点（不得停在按下点）。锚点 = 按下点（拖选应收敛为选区）。
#[gpui::test]
async fn drag_select_frame_coalesced_and_flushes_on_up(cx: &mut TestAppContext) {
    let text = "line0\nline1\nline2\nline3\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let (lh, gutter) = cx.update(|_, cx| {
        let m = host.read(cx).ed.read(cx).test_metrics();
        (m.1.max(1.), m.2)
    });
    let mods = Modifiers::default();
    let row1_start = "line0\n".len();
    let y = px(lh * 1.5);
    let caret = cx.update(|_, cx| host.read(cx).ed.clone());
    // 「真实字符边界 → 命中 offset」参考：直接单击同点，取光标落位（head）。
    // （不硬编码 col 映射：命中/边界语义由既有 `mouse_click_lands_on_ascii_char_*`
    // 提测，这里只断言「拖选结果 == 直接点击结果」。）
    let click_head = |cx: &mut VisualTestContext, col: usize| -> usize {
        let x = cx.update(|window, cx| {
            px(gutter + caret.read(cx).test_char_boundary_x(window, 1, col))
        });
        cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
        settle(cx);
        editor_selection(&host, cx).head()
    };
    let x_down = cx.update(|window, cx| {
        px(gutter + caret.read(cx).test_char_boundary_x(window, 1, 2))
    });
    let x_a = cx.update(|window, cx| {
        px(gutter + caret.read(cx).test_char_boundary_x(window, 1, 4))
    });
    let x_c = cx.update(|window, cx| {
        px(gutter + caret.read(cx).test_char_boundary_x(window, 1, 12.min(5)))
    });
    let ref_a = click_head(cx, 4);
    let ref_c = click_head(cx, 12.min(5));
    // 按下于第 1 行 col=2（行首偏 2 字），开始拖选。
    {
        let x = x_down;
        cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
        settle(cx);
    }
    // ① 逐帧拖到 x_a → 选区头随帧落下，等于单击同点的命中。
    cx.simulate_mouse_move(point(x_a, y), MouseButton::Left, mods);
    settle(cx);
    let mid = editor_selection(&host, cx);
    assert_eq!(mid.head(), ref_a, "拖到该点 → 选区头应等于单击同点命中");
    assert!(!mid.is_collapsed(), "拖选进行中应收敛为选区");
    assert_eq!(mid.anchor(), row1_start + 2, "锚点 = 按下点不应漂移");
    // ② 跨帧收尾：连续两次快速移动 + 抬起（中间不落帧）→ mouseup 落地最后一次。
    let x_b = cx.update(|window, cx| {
        px(gutter + caret.read(cx).test_char_boundary_x(window, 1, 8))
    });
    cx.simulate_mouse_move(point(x_b, y), MouseButton::Left, mods);
    cx.simulate_mouse_move(point(x_c, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x_c, y), MouseButton::Left, mods);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(
        sel.head(),
        ref_c,
        "mouseup 应落地最后一次拖点（否则选区停在按下点 = 回归）"
    );
    assert!(!sel.is_collapsed(), "拖选应收敛为选区（anchor≠head）");
}

#[gpui::test]
fn mouse_click_lands_on_ascii_char_boundaries(cx: &mut TestAppContext) {
    // 回归护栏：等宽 ASCII 命中测试在接入真实行布局后仍应精确落在字符边界。
    let line = "abcdef";
    let (host, cx) = open(cx, line);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    for (k, expected_head) in [(1usize, 1usize), (2, 2), (3, 3), (6, 6)] {
        let x = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, 0, expected_head))
        });
        let mods = Modifiers::default();
        cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
        settle(cx);
        assert_eq!(
            editor_selection(&host, cx).head(),
            expected_head,
            "点击第 {k} 个 ASCII 字符右边界应落在第 {k} 字符后"
        );
    }
}

#[gpui::test]
fn mouse_click_lands_on_cjk_char_boundaries(cx: &mut TestAppContext) {
    // 回归（2026-09-15 真机反馈）：中文行点击中间输入，实际偏移到更后面。
    // 根因：命中测试按「每字符 = 1×ASCII 字符宽」等宽近似，而 CJK 全角字实际
    // 宽 2× → 点击第 k 个字被算成第 2k 个字。现在用真实行布局
    // `closest_index_for_x` 做像素→字符边界映射，点击即落点。
    let line = "中华文字"; // 4 个全角字：每字 3 字节
    let (host, cx) = open(cx, line);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    for (k, expected_head) in [(1usize, 3usize), (2, 6), (3, 9), (4, 12)] {
        let x = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, 0, expected_head))
        });
        let mods = Modifiers::default();
        cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
        cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
        settle(cx);
        let head = editor_selection(&host, cx).head();
        assert_eq!(head, expected_head, "点击第 {k} 个全角字右边界应落在第 {k} 字后");
    }
}

// ---------------------------------------------------------------------------
// 多击选中（双击选词 / 三击选整行；与 Ctrl+←→ 同一 `is_word_char` 词字符定义）
// ---------------------------------------------------------------------------

#[gpui::test]
fn double_click_selects_ascii_word(cx: &mut TestAppContext) {
    // 双击 ASCII 标识符（含下划线）中任意字符位 → 整词被选中（锚=词首、头=词尾精确）。
    let text = "let foo_bar = 42;";
    // 词 `foo_bar` = 文本中从 `find` 起 7 字节；边界由实算推导（K143）。
    let word_start = text.find("foo_bar").unwrap();
    let word_end = word_start + "foo_bar".len();
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 双击点在词中部（词首 + 2 字节，'o' 与 '_' 之间）。
    let mid = word_start + 2;
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, mid))
    });
    simulate_multi_click(&mut *cx, point(x, y), 2);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.anchor(), word_start, "锚=词首");
    assert_eq!(sel.head(), word_end, "头=词尾");
    assert_eq!(sel.range(), word_start..word_end, "整词 [4,11)");
}

#[gpui::test]
fn double_click_selects_cjk_run(cx: &mut TestAppContext) {
    // 双击中文连串内任意字 → 整串选中（CJK 全角字 `is_alphanumeric()==true` →
    // `is_word_char` 词字符，与 Ctrl+←→ 同语义）。
    let text = "这是中文连串"; // 6 个全角字 × 3 字节 = 18 字节
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 双击第 3 字后边界（行内字节 9 = 「文」前）→ 整串 [0,18)。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 9))
    });
    simulate_multi_click(&mut *cx, point(x, y), 2);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 0..text.len(), "应为整串 [0,18)");
}

#[gpui::test]
fn double_click_on_non_word_point_selects_nothing(cx: &mut TestAppContext) {
    // 双击「词外」点（非词字符处、且该点前一字符也非词）→ 不产生词选区（折叠在单击
    // 落位）。**紧贴词后的标点/空白会选前词**（word_end_boundary 用例）；本测试只用
    // prev 非词的间隙场景：逗号后空格 / 分号后空格。
    let text = "abc, def; 中文，测试";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 空格字节偏移由 `find`/`rfind` 实算：off 4 = 逗号后空格（prev=','）、off 9 =
    // 分号后空格（prev=';'）——两点的前一字符均非词 → 空范围。
    let offs = [text.find(' ').unwrap(), text.rfind(' ').unwrap()];
    for off in offs {
        let x = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, 0, off))
        });
        simulate_multi_click(&mut *cx, point(x, y), 2);
        settle(cx);
        let sel = editor_selection(&host, cx);
        assert!(sel.is_collapsed(), "off={off} 应折叠（不选词）: {sel:?}");
        assert_eq!(sel.head(), off, "off={off} 光标应落在双击位");
    }
}

#[gpui::test]
fn double_click_word_end_boundary_selects_preceding_word(cx: &mut TestAppContext) {
    // 词尾边界双击（对齐 VS Code）：双击词末字右半格 → offset 折算到词尾（offset 处为
    // 空白/换行/EOF、前一字符是词字符）→ 选中前一个词。逐例（期望由实算推导，K143）：
    //  - off 4（行 0 词「word」后空格）→ [0,4)
    //  - off 9（行 0 词「here」后换行）→ [5,9)
    //  - off 14（行 1 词「last」后文档结尾）→ [10,14)
    let text = "word here\nlast";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y0 = px(lh * 0.5); // 行 0
    let y1 = px(lh * 1.5); // 行 1
    let cases = [(0, 4usize, 0usize..4usize), (0, 9usize, 5usize..9usize)];
    for (row, off, expect) in cases {
        let x = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, row, off))
        });
        let y = if row == 0 { y0 } else { y1 };
        simulate_multi_click(&mut *cx, point(x, y), 2);
        settle(cx);
        let sel = editor_selection(&host, cx);
        assert_eq!(sel.range(), expect, "row={row} off={off} 应选前一个词");
    }
    // 文档结尾：行 1「last」=[10,14)，双击 offset 14（=文档末尾边界）→ [10,14)。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 1, 14))
    });
    simulate_multi_click(&mut *cx, point(x, y1), 2);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 10..14, "文档结尾边界 → 前词「last」[10,14)");
}

#[gpui::test]
fn double_click_word_then_drag_extends_char(cx: &mut TestAppContext) {
    // 双击选词后按住拖动 → 选区头从词尾**逐字符**扩展（复用既有拖选 set_head，
    // 非词步：拖到「ghi」中部应停在中间字符而非整词右界）。
    let text = "abc def ghi";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 双击「def」中部（字节 5）→ 选区 [4,7)。
    let x1 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 5))
    });
    simulate_multi_click_down(&mut *cx, point(x1, y), 2);
    settle(cx);
    assert_eq!(editor_selection(&host, cx).range(), 4..7, "双击 = 词 [4,7)");
    // 按住拖动到「ghi」中部（字节 9 = 'h' 后）→ 头逐字符到 9。
    let x2 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 9))
    });
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x2, y), MouseButton::Left, mods);
    settle(cx); // render 开头 flush_pending_drag → set_head
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.anchor(), 4, "锚保持不变=词首");
    assert_eq!(sel.head(), 9, "头应逐字符到 9（若词步会跳 11）");
    assert_eq!(sel.range(), 4..9);
    cx.simulate_mouse_up(point(x2, y), MouseButton::Left, mods);
}

#[gpui::test]
fn double_click_then_jitter_keeps_full_word(cx: &mut TestAppContext) {
    // 回归（2026-12-18 真机反馈）：高采样率鼠标在双击「按下-抬起」之间发出 1px 级
    // `WM_MOUSEMOVE`，旧实现把 `pending_drag` 落地成 `set_head(点击字位)` → 整词选区
    // 坍缩成「词首..点击字位」（AtomicU64 → At / Ato）。mousedown 后位移 ≤ 4 逻辑
    // 像素视为抖动、忽略 move；双击词选区必须保持整词。
    // 判别式（K201/K173）：撤掉抖动过滤 → 下方 +1px move 后 head 被改写为
    // `word_start + 3`（7）→ 红。
    let text = "let AtomicU64 = 42;";
    // `AtomicU64` 在 `"let "` 之后 = 字节 4 起；len = 9 → 词范围 [4,13)。
    let word_start = text.find("AtomicU64").unwrap(); // 4
    let word_end = word_start + 9; // 4 + 9 = 13
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 双击词中部（词首 + 3 字节 = 7）。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, word_start + 3))
    });
    simulate_multi_click_down(&mut *cx, point(x, y), 2);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        word_start..word_end,
        "双击 = 整词 [4,13)"
    );
    // 按下-抬起之间的 1px 抖动 move：不改变整词选区。
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(px(x.as_f32() + 1.), y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        word_start..word_end,
        "1px 抖动 move 不应把整词坍缩到点击字位"
    );
    // —— 抖动门一次性解除（N1）：首次越阈后过滤不再生效 ——
    // ① 真实拖选：move 到明显越阈位置（词首 + 7 字节 = 11，距起点 ≈4 字符 > 4px）
    //    → head 逐字符跟到 11。
    // ② 再拖回「点击字位 +1px」（距起点 ≤ 4px 的抖动区）→ head 回到 7：证明首次越阈
    //    已解除过滤，不存在「拖回起点 4px 内不更新」。
    // 判别式（K201/K173）：若阈值判断做成永久生效（未在首次越阈解除），第 ② 步 head
    // 会停在 11 → 红。
    let x_far = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, word_start + 7))
    });
    cx.simulate_mouse_move(point(x_far, y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        word_start..word_start + 7,
        "越阈拖选应逐字符到 word_start+7（11）"
    );
    cx.simulate_mouse_move(point(px(x.as_f32() + 1.), y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        word_start..word_start + 3,
        "首次越阈已解除过滤：拖回抖动区 head 应回到点击字位 7"
    );
    // 收尾复原整词，保持下方既有 mouse_up 断言（抬起后仍是整词）。
    let x_word_end = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, word_end))
    });
    cx.simulate_mouse_move(point(x_word_end, y), MouseButton::Left, mods);
    settle(cx);
    // 抬起后仍是整词。
    cx.simulate_mouse_up(point(px(x.as_f32() + 1.), y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        word_start..word_end,
        "mouse_up 后仍保持整词选区"
    );
}

#[gpui::test]
fn triple_click_selects_whole_line_no_newline(cx: &mut TestAppContext) {
    // 三击 = click_count 1→2→3 每击重入：第 2 击选词、第 3 击以整逻辑行覆盖
    // （锚=行首、头=行尾字节，**不含行尾换行符**）。
    let text = "abc def\n中文行 here\nxyz\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 1.5); // 第 2 行（中文行）
    // 三击点在第 2 行「here」中部（行内字节 12 = 'r' 处）。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 1, 12))
    });
    // 击 1：单击落位（折叠）。
    simulate_multi_click(&mut *cx, point(x, y), 1);
    settle(cx);
    assert!(editor_selection(&host, cx).is_collapsed(), "单击应折叠");
    // 击 2：双击选词（「here」=[18,22)）。
    simulate_multi_click(&mut *cx, point(x, y), 2);
    settle(cx);
    let line_start = "abc def\n".len(); // 8
    let line_end = line_start + "中文行 here".len(); // 22
    let s2 = editor_selection(&host, cx);
    assert_eq!(s2.range(), 18..line_end, "第 2 击=词 [18,22)");
    // 击 3：三击 → 整逻辑行 [8,22)，覆盖词选区，且不含行 2 的换行符。
    simulate_multi_click(&mut *cx, point(x, y), 3);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.anchor(), line_start, "锚=行首");
    assert_eq!(sel.head(), line_end, "头=行尾（不含换行符）");
    assert_eq!(sel.range(), line_start..line_end);
    assert_eq!(sel.len_bytes(), "中文行 here".len(), "选区长=行内容（不含 \\n）");
    // 三击后首选列记**行尾**（头在行尾，按 ↑/↓ 不跳列 0）：行「中文行 here」= 8 字符。
    assert_eq!(sel.preferred_column, Some(8), "三击首选列=行尾列（修正 2）");
}

#[gpui::test]
fn triple_click_line_then_drag_extends_char(cx: &mut TestAppContext) {
    // 三击整行后按住拖动 → 头从行尾按字符扩展（跨行到目标字节）。
    let text = "abc def\nuvw xyz\nqwerty";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y0 = px(lh * 0.5); // 行 0
    let y1 = px(lh * 1.5); // 行 1
    // 三击行 0（点「d」= 字节 4）→ 选区 [0,7)。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 4))
    });
    simulate_multi_click_down(&mut *cx, point(x, y0), 3);
    settle(cx);
    assert_eq!(editor_selection(&host, cx).range(), 0..7, "三击=行 [0,7)");
    // 按住拖动到行 1「xyz」中部（行内字节 5 = 'y' 前，绝对 13）→ 头逐字符到 13。
    let x2 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 1, 5))
    });
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x2, y1), MouseButton::Left, mods);
    settle(cx);
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.anchor(), 0, "锚=行首");
    assert_eq!(sel.head(), 13, "头=行 1 字符边界（逐字符扩展）");
    assert_eq!(sel.range(), 0..13);
    cx.simulate_mouse_up(point(x2, y1), MouseButton::Left, mods);
}

#[gpui::test]
fn triple_click_then_jitter_keeps_line(cx: &mut TestAppContext) {
    // 回归（2026-12-18 同源）：三击选整行后，按下-抬起之间的 1px 抖动 move 不得把
    // 行选区改写为「行首..点击字位」。行 0 = `"word here"` = 0..9（不含换行符，
    // 换行在字节 9）。
    // 判别式（K201/K173）：撤掉抖动过滤 → 下方 +1px move 后 head = 4（三击点字节）
    // → 红。
    let text = "word here\nlast";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 三击行 0 字节 4（`"word"` 后）→ 行内容 [0,9)。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 4))
    });
    simulate_multi_click_down(&mut *cx, point(x, y), 3);
    settle(cx);
    assert_eq!(editor_selection(&host, cx).range(), 0..9, "三击 = 整行 [0,9)");
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(px(x.as_f32() + 1.), y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        0..9,
        "1px 抖动 move 不应把整行坍缩到点击字位"
    );
    cx.simulate_mouse_up(point(px(x.as_f32() + 1.), y), MouseButton::Left, mods);
    settle(cx);
    assert_eq!(
        editor_selection(&host, cx).range(),
        0..9,
        "mouse_up 后仍保持整行选区"
    );
}

#[gpui::test]
fn mouse_drag_selects_across_rows_rust_vs_plain(cx: &mut TestAppContext) {
    // 复现调查：大文档测试.rs 无法鼠标选择、而 .txt/.md 正常。
    // 组件内鼠标逻辑与语言无关，此测试把「带 Rust 高亮」与「纯文本」并排验证，
    // 确认是否为语言/高亮路径引起。
    for lang in [Some("rust"), Some("markdown"), None] {
        let text = "fn main() {\n    let s = \"hello\";\n    // 注释\n}\n";
        let (host, cx) = open(&mut *cx, text);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        ed.update(cx, |ed, _| ed.set_language(lang));
        focus(&host, cx);
        settle(cx);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
        let x1 = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 2))
        });
        let x2 = cx.update(|window, cx| {
            px(gutter + ed.read(cx).test_char_boundary_x(window, 2, 3))
        });
        let y1 = px(lh * 0.5);
        let y2 = px(lh * 2.5);
        let mods = Modifiers::default();
        cx.simulate_mouse_move(point(x1, y1), MouseButton::Left, mods);
        cx.simulate_mouse_down(point(x1, y1), MouseButton::Left, mods);
        cx.simulate_mouse_move(point(x2, y2), MouseButton::Left, mods);
        cx.simulate_mouse_up(point(x2, y2), MouseButton::Left, mods);
        settle(cx);
        let sel = editor_selection(&host, cx);
        assert!(
            !sel.is_collapsed(),
            "lang={lang:?}: 拖选应形成选区，sel={sel:?}"
        );
        assert_eq!(sel.range().start, 2, "lang={lang:?} 选区起点");
        assert_eq!(
            sel.range().end,
            "fn main() {\n    let s = \"hello\";\n".len() + 3,
            "lang={lang:?} 选区终点应在第 3 行第 4 字符后"
        );
    }
}

// ---------------------------------------------------------------------------
// 单击/双击同词高亮（word highlight，2026-12-07）：单击词 → 该词与可见区其它相同词
// 一起高亮并定格；双击词 → 钉 Double（2026-12-08 二轮决策终态：同词高亮**恒亮且不盖过
// 选区底**——选词整体在选区内显示普通选区色、词未选中部分与同行其它相同词保留同词
// 底色）；点空白/标点/三击 → 清除。
// 按用户性能裁定改型：**只对当前可见逻辑行逐行即时扫**（O(可见字节)/帧、与文档规模
// 无关，无全文扫描、无 200k 行门限；详见 `row_word_layers`）。
// ---------------------------------------------------------------------------

/// 同词高亮测试：经真实 `build_rows` 路径拍行窗口（文本 + 渲染消费的合并后样式段），
/// 返回 `(行文本, [(字节区间, 样式)...])` —— 选区/同词层都在 `highlight_override`。
fn word_hl_rows(
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
    lo: usize,
    hi: usize,
) -> Vec<(String, Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>)> {
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, lo, hi))
    })
}

/// 当前全局主题的同词高亮四色 `(click_bg, click_peer_bg, dbl_bg, dbl_peer_bg)`——与
/// `refresh_metrics`（layout.rs）同源 `Theme::global(cx).colors.editor_word_hl_*`。
/// **期望值禁硬编码 hex**：字面值由 theme.rs 的 pin 测试兜底，此处行为测试只断言「该
/// 段带正确主题 token 底色」（撤 word 层渲染 → 红；将来换主题色这类断言仍绿）。
fn word_hl_theme_colors(
    cx: &mut VisualTestContext,
) -> (gpui::Hsla, gpui::Hsla, gpui::Hsla, gpui::Hsla) {
    cx.update(|_, cx| {
        let c = ui::theme::Theme::global(cx).colors;
        (
            c.editor_word_hl_click_bg.into(),
            c.editor_word_hl_click_peer_bg.into(),
            c.editor_word_hl_dbl_bg.into(),
            c.editor_word_hl_dbl_peer_bg.into(),
        )
    })
}

#[gpui::test]
fn word_hl_single_click_paints_focus_and_peers(cx: &mut TestAppContext) {
    // 文内重复词（ASCII 标识符 + 中文连串混排特征）：单击行 0 第二个「foo」中部（字节
    // 9）→ 聚焦词 [8,11) 底色 = 主题 `editor_word_hl_click_bg`、全文其它「foo」（行 0
    // [0,3) / 行 1 [4,7)）底色 = 主题 `editor_word_hl_click_peer_bg`、非该词（bar/qux）
    // 无底。期望 = 当前全局主题 token（Single 坍缩分支 focus/peer 整词，rows.rs
    // `row_word_layers`；字面值见 theme.rs pin 测试，不硬编码 hex）。
    let text = "foo bar foo\nbaz foo qux";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 9))
    });
    simulate_multi_click(&mut *cx, point(x, y), 1);
    settle(cx);
    let rows = word_hl_rows(&host, cx, 0, 1);
    let (focus_c, peer_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    let r0 = &rows[0].1;
    assert!(
        r0.iter().any(|(r, s)| r.start == 8 && r.end == 11 && s.background_color == Some(focus_c)),
        "聚焦词 [8,11) 应带 主题 click_bg 底: {r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 0 && r.end == 3 && s.background_color == Some(peer_c)),
        "同行同词 [0,3) 应带 主题 click_peer_bg: {r0:?}"
    );
    assert!(
        !r0.iter().any(|(r, _)| r.start == 4 && r.end == 7),
        "非该词（bar）不应产生任何段: {r0:?}"
    );
    let r1 = &rows[1].1;
    assert!(
        r1.iter().any(|(r, s)| r.start == 4 && r.end == 7 && s.background_color == Some(peer_c)),
        "行 1 同词 [4,7) 应带 peer 色: {r1:?}"
    );
    assert!(
        !r1.iter().any(|(r, _)| r.start == 0 && r.end == 3),
        "行 1 非该词（baz）不应有任何段: {r1:?}"
    );
}

#[gpui::test]
fn word_hl_double_click_selection_visible_peers_remain(cx: &mut TestAppContext) {
    // 2026-12-08 用户三连决策：双击 = 选整词 → 片段=整词 → 锚词整词选区色（2 档，merge
    // 选区路径上色，word 层跳过该片段）、其它相同词整词 1 档 = 主题
    // `editor_word_hl_click_bg`（片段=整词；非空选区三档分支 1 档用 click_bg，不随
    // mode，rows.rs `row_word_layers`）。pin（Double）仍钉住，选区仍是真选区 [0,3)
    // （可复制/撤销语义不变）。
    // 判别式（K201/K173）：回本轮前实现（非空选区恒渲染、peer 整词 Double peer
    // #1e4352）→ [4,7) 非 click_bg → 红；回更早「非空选区隐藏 word 层」→ [4,7) 无段 → 红。
    let text = "foo foo";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 1))
    });
    simulate_multi_click(&mut *cx, point(x, y), 2);
    settle(cx);
    // pin 仍在（模式 = Double），选区仍是 [0,3)。
    let mode = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_mode());
    assert_eq!(
        mode,
        Some(crate::editor::view::WordHlMode::Double),
        "双击仍钉 Double"
    );
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 0..3, "双击选区仍是 [0,3)");
    // 渲染三档（双击=选整词 → 片段=整词）：[0,3) = 主题选区色（2 档，merge 选区路径
    // 上色，word 层跳过锚词整词）；同行其它相同词 [4,7) = 1 档 click_bg（片段=整词）。
    let rows = word_hl_rows(&host, cx, 0, 0);
    let sel_bg: gpui::Hsla = cx.update(|_, cx| host.read(cx).ed.read(cx).test_sel_and_fold_bg().0);
    let (t1_c, _base0, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    let r0 = &rows[0].1;
    assert!(
        r0.iter().any(|(r, s)| r.start == 0 && r.end == 3 && s.background_color == Some(sel_bg)),
        "[0,3) 应带选区色（2 档整词）：{r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 4 && r.end == 7 && s.background_color == Some(t1_c)),
        "同行其它相同词 [4,7) 应带 1 档 click_bg（整词=片段整词）: {r0:?}"
    );
}

#[gpui::test]
fn word_hl_drag_partial_selection_keeps_partial_highlight(cx: &mut TestAppContext) {
    // 2026-12-08 用户三连决策：**片段定位 = 词内相对位置镜像**——锚词里选中 x..y 字节，
    // 其它相同词亮各自 x..y 字节；**三档颜色统一一套**（非空选区三档分支，rows.rs
    // `row_word_layers`） = 0 档整词基础 = 主题 `editor_word_hl_click_peer_bg`、1 档其它
    // 词选中片段 = 主题 `editor_word_hl_click_bg`、2 档锚词选中片段选区色（merge 选区
    // 路径上色，word 层跳过该片段）；单击/双击不再细分。拖选首 foo [1,3) 的行 0 期望段：
    // [0,1)==click_peer_bg（0 档锚前缀）、[1,3)==选区色（2 档）、[4,5)==click_peer_bg
    // （0 档 peer 前缀）、[5,7)==click_bg（1 档 peer 片段「oo」）、bar [8,11) 无段。
    // 判别式（K201/K173）：回本轮前实现（无选区三档分支，锚词整词 click_bg / peer 整词
    // click_peer_bg）→ [0,1) 非 click_peer_bg / 无独立 [5,7) click_bg → 红；回更早「word
    // 后置盖选区底」→ [1,3) 被 click_bg 盖住 → sel_bg 断言红。
    let text = "foo foo bar";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    // 首个「foo」内部拖选 [1,3)（mousedown 于字节 1 界、拖到字节 3 界、up）。
    let x1 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 1))
    });
    let x2 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 3))
    });
    let y = px(lh * 0.5);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x1, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x1, y), MouseButton::Left, mods);
    cx.simulate_mouse_move(point(x2, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x2, y), MouseButton::Left, mods);
    settle(cx);
    // 选区应是**局部** [1,3)（逐字符，无词吸附）。
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 1..3, "拖选一局部应呈 [1,3)，非整词 [0,3): sel={sel:?}");
    // 渲染三档（用户三连决策）：行 0 段——[0,1)=0 档锚前缀、[1,3)=2 档选区色、[4,5)=
    // 0 档 peer 前缀、[5,7)=1 档 peer 片段（词内相对镜像）；bar [8,11) 无任何段。
    let rows = word_hl_rows(&host, cx, 0, 0);
    let (t1_c, t0_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    let r0 = &rows[0].1;
    let sel_bg: gpui::Hsla = cx.update(|_, cx| host.read(cx).ed.read(cx).test_sel_and_fold_bg().0);
    assert!(
        r0.iter().any(|(r, s)| r.start == 1 && r.end == 3 && s.background_color == Some(sel_bg)),
        "锚词选中片段 [1,3) 应带选区色（2 档）: {r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 0 && r.end == 1 && s.background_color == Some(t0_c)),
        "锚词未选中前缀 [0,1) 应带 0 档基础 click_peer_bg: {r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 4 && r.end == 5 && s.background_color == Some(t0_c)),
        "peer 词未选中前缀 [4,5) 应带 0 档基础 click_peer_bg: {r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 5 && r.end == 7 && s.background_color == Some(t1_c)),
        "peer 词镜像片段 [5,7) 应带 1 档 click_bg: {r0:?}"
    );
    assert!(
        !r0.iter().any(|(r, _)| r.start == 8 && r.end == 11),
        "非该词（bar）不应产生任何段: {r0:?}"
    );
}

#[gpui::test]
fn word_hl_pinned_until_next_click(cx: &mut TestAppContext) {
    // 单击词 A → 高亮钉；单击**孤立空白**（前后皆非词字符）→ 清；单击词 B → 换钉。
    // 「foo  bar foo\nbaz qux」：foo[0,3) / 空格3 / 空格4（孤立，offset 4 →
    // word_range_at 空）/ bar[5,8) / foo[9,12)；行 1 qux[17,20)；总长 20。
    let text = "foo  bar foo\nbaz qux";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y0 = px(lh * 0.5);
    let y1 = px(lh * 1.5);
    // ① 单击「bar」（字节 5..8）→ 钉 focus=bar。
    let x_bar = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 6))
    });
    simulate_multi_click(&mut *cx, point(x_bar, y0), 1);
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_focus()),
        Some(5..8),
        "单击词应钉 bar [5,8)"
    );
    // ② 单击孤立空白（字节 4，前后均非词字符）→ 清钉，且渲染无任何 word 色。
    let x_blank = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 4))
    });
    simulate_multi_click(&mut *cx, point(x_blank, y0), 1);
    settle(cx);
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_focus()).is_none(),
        "点孤立空白应清除钉"
    );
    let (focus_c, _peer_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    let rows_blank = word_hl_rows(&host, cx, 0, 0);
    assert!(
        !rows_blank[0].1
            .iter()
            .any(|(_, s)| s.background_color == Some(focus_c)),
        "点空白后不应再有 word 色: {:?}",
        rows_blank[0].1
    );
    // ③ 单击行 1「qux」（绝对 17..20）→ 换 pin + 渲染换词。
    let x_qux = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 1, 5))
    });
    simulate_multi_click(&mut *cx, point(x_qux, y1), 1);
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_focus()),
        Some(17..20),
        "单击 qux 应换钉 [17,20)"
    );
    let rows_qux = word_hl_rows(&host, cx, 1, 1);
    assert!(
        rows_qux[0]
            .1
            .iter()
            .any(|(r, s)| r.start == 4 && r.end == 7 && s.background_color == Some(focus_c)),
        "换 pin 后 qux 渲染为聚焦色: {:?}",
        rows_qux[0].1
    );
}

#[gpui::test]
fn word_hl_triple_click_clears(cx: &mut TestAppContext) {
    // 击次序列 1→2→3 后无同词高亮（三击选行语义不触发同词高亮；选区底色照常）。
    let text = "foo bar";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 1))
    });
    for cc in 1..=3 {
        simulate_multi_click(&mut *cx, point(x, y), cc);
        settle(cx);
    }
    let wl = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (ed.test_word_hl_focus(), ed.test_word_hl_mode())
    });
    assert_eq!(wl, (None, None), "三击后应清钉（无 focus/无 mode）");
    // 渲染层：不得再有任何 word 色（单击/双击/peer 四色都不该出现）——四色全部读
    // 当前主题 token，亮暗随主题（字面值见 theme.rs pin 测试，不硬编码 hex）。
    let rows = word_hl_rows(&host, cx, 0, 0);
    let (cb, cpb, db, dpb) = word_hl_theme_colors(cx);
    let singles = [cb, cpb, db, dpb];
    assert!(
        !rows[0]
            .1
            .iter()
            .any(|(_, s)| singles.contains(&s.background_color.unwrap_or(gpui::hsla(0., 0., 0., 0.)))),
        "三击后不应有任何 word 色: {:?}",
        rows[0].1
    );
}

#[gpui::test]
fn word_hl_visible_region_only(cx: &mut TestAppContext) {
    // 同词出现在**顶端可见行** + **底部远处行**；单击顶部词后高亮只来自「可见逻辑行
    // 逐行即时扫」（渲染期 row_word_layers 现扫，无全文扫描/无 200k 行门限）：
    //   ① 顶窗口快照 = 顶部该词（聚焦色）+ 可见区其它同词（peer 色）；
    //   ② 再滚动到底 → 底部远处该词以 peer 色出现（可见即亮，且总行数 > 200k 也亮）。
    // 行数 200_004 > 原 WORD_HL_MAX_LINES(200k)：对旧全文实现 `word_hl_ranges` 超限返回
    // None、全窗无色 → 本断言对旧实现对红；新可见区实现无门限 → 全绿。
    use crate::editor::view::WordHlMode;
    let filler_rows = 200_000usize; // + 首 3 行 + 尾 1 行 = 200_004 行
    let mut lines: Vec<String> = Vec::with_capacity(filler_rows + 4);
    lines.push("foo alpha".into()); // row 0：聚焦词 foo [0,3)
    lines.push("filler".into());    // row 1
    lines.push("beta foo".into());  // row 2：可见区 peer foo
    for _ in 0..filler_rows {
        lines.push("filler".into());
    }
    lines.push("omega foo".into()); // 末行：底部远处 peer foo
    let text = lines.join("\n");

    // 字节偏移由「join(\n)」尺寸推导（K143：先算再落值）：row i 的 line_start = Σ_{j<i}(len_j+1)。
    let row_start = |i: usize| -> usize { lines[..i].iter().map(|s| s.len() + 1).sum() };
    let top_foo = row_start(0)..row_start(0) + 3; // [0,3)
    let bottom_foo_row = lines.len() - 1;
    let bottom_foo = row_start(bottom_foo_row) + 6..row_start(bottom_foo_row) + 9; // "omega foo" 内

    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 直连钉顶部 foo（绕鼠标；on_mouse_down 走同款 set_word_hl）。
    ed.update(cx, |e, _| e.test_set_word_hl(WordHlMode::Single, top_foo.clone()));
    let _ = cx.refresh();
    cx.run_until_parked();

    let (focus_c, peer_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    assert_eq!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_focus()),
        Some(top_foo),
        "直连钉应记录聚焦范围"
    );

    // ① 顶窗口（行 0..2）→ 聚焦色 + 可见 peer。
    let rows = word_hl_rows(&host, cx, 0, 2);
    assert!(
        rows[0].1
            .iter()
            .any(|(r, s)| *r == (0..3) && s.background_color == Some(focus_c)),
        "顶部聚焦词应 click_bg 底: {:?}",
        rows[0].1
    );
    assert!(
        rows[2].1
            .iter()
            .any(|(r, s)| *r == (5..8) && s.background_color == Some(peer_c)),
        "可见区其它同词应 click_peer_bg 底: {:?}",
        rows[2].1
    );

    // ② 滚动到底 → 底部远处词可见 → peer 色出现（可见即亮；无 200k 门限）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.scroll_to_line(bottom_foo_row));
    });
    let _ = cx.refresh();
    cx.run_until_parked();
    let rows_bottom = word_hl_rows(&host, cx, bottom_foo_row, bottom_foo_row);
    assert_eq!(
        rows_bottom[0].0, "omega foo",
        "底窗快照应物化末行文本"
    );
    assert!(
        rows_bottom[0].1.iter().any(|(r, s)| {
            *r == (bottom_foo.start - row_start(bottom_foo_row)
                ..bottom_foo.end - row_start(bottom_foo_row))
                && s.background_color == Some(peer_c)
        }),
        "滚动到底后底部远处词应 peer（非聚焦、可见即亮）: {:?}",
        rows_bottom[0].1
    );
}

#[gpui::test]
fn word_hl_memo_reuses_across_frames_and_invalidates(cx: &mut TestAppContext) {
    // 行级即时扫 memo 生命周期：同 pin 连续两帧按 LineKey 复用（不再每帧 build_rows
    // 开头清空）；编辑只使受影响行（行 0）键失配重扫，未受影响行（行 1）保留命中；
    // 换 pin 随新 pin 全新 memo（旧命中不复用）。
    use crate::editor::view::WordHlMode;
    let text = "foo bar foo\nbaz foo qux";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |e, _| e.test_set_word_hl(WordHlMode::Single, 0..3));

    let h0 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    let _ = word_hl_rows(&host, cx, 0, 1);
    let h1 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    assert_eq!(h1, h0, "首帧两行应现扫写 memo（无命中）: {h0} → {h1}");

    let _ = word_hl_rows(&host, cx, 0, 1);
    let h2 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    assert!(
        h2 - h1 >= 2,
        "同 pin 连续帧应复用两行 memo（hits {h1} → {h2}）"
    );

    // 编辑行 0（同字节区间 0..0 插入 "x"，不换行）：行 0 戳变新 → 仅行 0 memo 失配重扫；
    // 行 1 为未受影响 suffix 行（行号/戳不变）→ 继续命中（hits 恰 +1）。
    // 用不 notify 的写回口（apply_replaces）确保中间没有隐式渲染帧抢先重填 memo。
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(0, 0));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.apply_replaces(&[(off..off, "x".to_string())]);
        });
    });
    let h3 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    let _ = word_hl_rows(&host, cx, 0, 1);
    let h4 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    assert_eq!(
        h4 - h3,
        1,
        "编辑行 0 后仅行 0 memo 失效重扫、未受影响行 1 仍命中: {h3} → {h4}"
    );
    let _ = word_hl_rows(&host, cx, 0, 1);
    let h5 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    assert!(h5 - h4 >= 2, "编辑后次帧两行应再次命中新 memo: {h4} → {h5}");

    // 换 pin（新词）→ 新 pin 全新空 memo，首帧不得命中旧 memo。
    ed.update(cx, |e, _| e.test_set_word_hl(WordHlMode::Single, 1..4));
    let h6 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    let _ = word_hl_rows(&host, cx, 0, 1);
    let h7 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_memo_hits());
    assert_eq!(h7, h6, "换 pin 应换全新 memo（首帧无命中）: {h6} → {h7}");
}

#[gpui::test]
fn word_hl_uses_word_boundary_for_cjk_and_underscore(cx: &mut TestAppContext) {
    // 词边界复用：CJK 连串（全角字 is_word_char）与下划线标识符整体成词——与
    // `movement::word_range_at` 完全一致（同词扫描逐字节复用 is_word_char）。
    // 「中文 foo_bar 中文」：中文[0,6) / foo_bar[7,14) / 中文[15,21)。
    let text = "中文 foo_bar 中文";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let y = px(lh * 0.5);
    // 单击第一个「中文」内部（字节 3 = 第二个全角字首）→ 聚焦整串 [0,6)。
    let x = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 3))
    });
    simulate_multi_click(&mut *cx, point(x, y), 1);
    settle(cx);
    let wl = cx.update(|_, cx| host.read(cx).ed.read(cx).test_word_hl_focus());
    assert_eq!(wl, Some(0..6), "CJK 连串应整串成词 [0,6)");
    let rows = word_hl_rows(&host, cx, 0, 0);
    let (focus_c, peer_c, _dbl_bg, _dbl_peer_bg) = word_hl_theme_colors(cx);
    let r0 = &rows[0].1;
    assert!(
        r0.iter().any(|(r, s)| r.start == 0 && r.end == 6 && s.background_color == Some(focus_c)),
        "CJK 聚焦词应整串着色: {r0:?}"
    );
    assert!(
        r0.iter().any(|(r, s)| r.start == 15 && r.end == 21 && s.background_color == Some(peer_c)),
        "行尾同串 CJK 应 peer 色: {r0:?}"
    );
    // 下划线标识符 foo_bar 是一个词：不得出现任何单元格（非该词）。
    assert!(
        !r0.iter().any(|(r, _)| r.start == 7 && r.end == 14),
        "下划线标识符 foo_bar 非该词，不应被高亮: {r0:?}"
    );
}

/// 回归（拖选生命周期终点之一，场景 c）：**拖到元素/窗口外松开**时元素级
/// `on_mouse_up`（受 `hitbox.is_hovered` 门控）不会派发——必须由 Capture 阶段的
/// `on_mouse_up_out` 复位 `dragging`，否则残留拖选态会让「后续仅移动鼠标」继续把
/// 选区从 anchor 一路拉长（与 P4 菜单项 `stop_propagation` 截断 MouseUp 同源）。
#[gpui::test]
fn mouse_drag_released_outside_does_not_extend_on_next_move(cx: &mut TestAppContext) {
    let text = "fn main() {\n    let s = \"hello\";\n    // 注释\n    let t = 1;\n}\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let x1 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 0, 2))
    });
    let x2 = cx.update(|window, cx| {
        px(gutter + ed.read(cx).test_char_boundary_x(window, 2, 3))
    });
    let y1 = px(lh * 0.5);
    let y2 = px(lh * 2.5);
    let mods = Modifiers::default();
    // 编辑区内按下 → 拖到第 3 行 → 形成跨行选区（此时 dragging=true）。
    cx.simulate_mouse_move(point(x1, y1), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x1, y1), MouseButton::Left, mods);
    cx.simulate_mouse_move(point(x2, y2), MouseButton::Left, mods);
    settle(cx);
    let extended = editor_selection(&host, cx);
    assert!(!extended.is_collapsed(), "拖选应已形成选区：{extended:?}");
    // 在远离编辑区/窗口的「窗口外」松开：元素级 on_mouse_up（hitbox 门控）不派发，
    // 走 on_mouse_up_out 复位拖选态。
    let far = point(px(-1000.), px(-1000.));
    cx.simulate_mouse_up(far, MouseButton::Left, mods);
    settle(cx);
    // 之后仅移动鼠标（不按任何键）到文档更深处：拖选态已复位 → 不得再把选区拉长。
    let far_in = point(x2, px(lh * 3.5));
    cx.simulate_mouse_move(far_in, MouseButton::Left, mods);
    settle(cx);
    let after = editor_selection(&host, cx);
    assert_eq!(
        (after.range().start, after.range().end),
        (extended.range().start, extended.range().end),
        "窗口外松开后仅移动鼠标不得继续扩选：{extended:?} → {after:?}"
    );
}

/// 拖选边缘自动横向滚动（左缘，逆向拖选）：横向滚到最右后按下，鼠标拖到视口
/// 左缘外/窗口外 → 事件驱动自动向左滚（hscroll_px 减小到 0），anchor 不动、head
/// 向左扩展（reversed）；窗口外松手不残留拖选态。
/// 判别式（K201/K173）：撤掉窗口级拖选监听/自动滚动 → hscroll_px 保持最右 → 红。
#[gpui::test]
fn drag_select_autoscrolls_horizontally_past_left_edge(cx: &mut TestAppContext) {
    let long = "x".repeat(600);
    let (host, cx) = open(cx, &long);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let cw = cw.max(1.0);
    let lh = lh.max(1.0);
    let max_px = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        max_px > 200.0,
        "超宽行应产生足够横向量程（max={max_px:.1}）"
    );
    // 先横向滚到最右。
    let max_cols = (max_px / cw).ceil() as usize;
    ed.update(cx, |ed, _| ed.test_set_hscroll(max_cols));
    settle(cx);
    let h_before = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(
        h_before > max_px - cw,
        "应先滚到最右（h={h_before:.1} max={max_px:.1} cw={cw:.2}）"
    );
    let bounds = cx.debug_bounds("code-editor").expect("编辑器应渲染");
    let y = px(bounds.origin.y.as_f32() + lh * 0.5);
    let x_down = px(bounds.origin.x.as_f32() + gutter + 200.0);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x_down, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x_down, y), MouseButton::Left, mods);
    settle(cx);
    let anchor = editor_selection(&host, cx).anchor();
    assert!(
        anchor > 100,
        "按下点应落在长行后段（anchor={anchor}，hscroll={h_before:.1}）"
    );
    // 从右往左拖到视口左缘外（窗口外负坐标）：每事件触发自动横滚。
    let x_far_left = px(bounds.origin.x.as_f32() - 5000.0);
    for _ in 0..20 {
        cx.simulate_mouse_move(point(x_far_left, y), MouseButton::Left, mods);
        settle(cx);
        let h = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
        if h <= 0.5 {
            break;
        }
    }
    let h_after = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(
        h_after <= 0.5,
        "拖到视口左缘外应自动向左滚到 0（h={h_before:.1} → {h_after:.1}）"
    );
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.anchor(), anchor, "自动横滚不得让 anchor 漂移");
    assert!(
        sel.head() < anchor,
        "head 应向左扩展（head={} anchor={anchor}）",
        sel.head()
    );
    assert!(sel.reversed(), "从右往左拖选应为 reversed");
    assert_eq!(sel.range(), 0..anchor, "滚到最左且指针在文本左缘 → [0, anchor)");
    // 窗口外松手 → 拖选态不残留（后续仅移动鼠标不再扩选）。
    cx.simulate_mouse_up(point(x_far_left, y), MouseButton::Left, mods);
    settle(cx);
    let after_up = editor_selection(&host, cx);
    let x_inside = px(bounds.origin.x.as_f32() + gutter + 20.0);
    cx.simulate_mouse_move(point(x_inside, y), MouseButton::Left, mods);
    settle(cx);
    let after_move = editor_selection(&host, cx);
    assert_eq!(
        after_move.range(),
        after_up.range(),
        "窗口外松手后仅移动鼠标不得继续扩选：{after_up:?} → {after_move:?}"
    );
}

/// 拖选边缘自动纵向滚动（下/上）：长文档向下拖出视口底 → scroll 增大且 head 向下
/// 行推进；再向上拖出视口顶 → scroll 减小且 head 向上行推进；anchor 始终不动。
/// 判别式（K201/K173）：撤掉自动滚动 → desired_scroll 不变/head 不推进 → 红。
#[gpui::test]
fn drag_select_autoscrolls_vertically_past_viewport_edges(cx: &mut TestAppContext) {
    let text: String = (0..400).map(|i| format!("line {i}\n")).collect();
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let lh = lh.max(1.0);
    let bounds = cx.debug_bounds("code-editor").expect("编辑器应渲染");
    let mods = Modifiers::default();
    let x = px(bounds.origin.x.as_f32() + gutter + 20.0);
    let y_down = px(bounds.origin.y.as_f32() + lh * 1.5);
    cx.simulate_mouse_move(point(x, y_down), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y_down), MouseButton::Left, mods);
    settle(cx);
    let anchor = editor_selection(&host, cx).anchor();
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_desired_scroll_px()),
        0.0,
        "初始应在文档顶"
    );
    // 向下拖出视口底。
    let y_far_bottom = px(bounds.origin.y.as_f32() + bounds.size.height.as_f32() + 1000.0);
    for _ in 0..16 {
        cx.simulate_mouse_move(point(x, y_far_bottom), MouseButton::Left, mods);
        settle(cx);
    }
    let scroll_down = cx.update(|_, cx| ed.read(cx).test_desired_scroll_px());
    assert!(
        scroll_down > lh * 6.0,
        "向下拖出视口底应自动向下滚（desired_scroll={scroll_down:.1} lh={lh:.1}）"
    );
    let down_sel = editor_selection(&host, cx);
    assert_eq!(down_sel.anchor(), anchor, "向下自动滚 anchor 不动");
    assert!(
        down_sel.head() > anchor + 100,
        "向下自动滚 head 应随滚动向后推进（head={} anchor={anchor}）",
        down_sel.head()
    );
    assert!(!down_sel.reversed(), "向下拖选应为正向选区");
    cx.simulate_mouse_up(point(x, y_far_bottom), MouseButton::Left, mods);
    settle(cx);

    // 再滚到文档中部并向上拖出视口顶：scroll 减小、head 向上行推进。
    let start_px = lh * 60.0;
    ed.update(cx, |ed, _| ed.test_scroll_to_px(start_px));
    settle(cx);
    let scroll_before_up = cx.update(|_, cx| ed.read(cx).test_desired_scroll_px());
    assert!(scroll_before_up > lh * 30.0, "应已滚到中部（{scroll_before_up:.1}）");
    let y_mid = px(bounds.origin.y.as_f32() + lh * 2.5);
    cx.simulate_mouse_move(point(x, y_mid), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y_mid), MouseButton::Left, mods);
    settle(cx);
    let anchor_up = editor_selection(&host, cx).anchor();
    let y_far_top = px(bounds.origin.y.as_f32() - 1000.0);
    for _ in 0..16 {
        cx.simulate_mouse_move(point(x, y_far_top), MouseButton::Left, mods);
        settle(cx);
    }
    let scroll_up = cx.update(|_, cx| ed.read(cx).test_desired_scroll_px());
    assert!(
        scroll_up < scroll_before_up - lh * 3.0,
        "向上拖出视口顶应自动向上滚（{scroll_before_up:.1} → {scroll_up:.1}）"
    );
    let up_sel = editor_selection(&host, cx);
    assert_eq!(up_sel.anchor(), anchor_up, "向上自动滚 anchor 不动");
    assert!(
        up_sel.head() < anchor_up,
        "向上自动滚 head 应向左/前行推进（head={} anchor={anchor_up}）",
        up_sel.head()
    );
    cx.simulate_mouse_up(point(x, y_far_top), MouseButton::Left, mods);
    settle(cx);
}

#[gpui::test]
fn caret_image_is_laid_out_when_focused(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "abc\nxyz");
    focus(&host, cx);
    settle(cx);
    // 回归（2026-09-15 实机）：光标此前画画的是 colors.accent（Light 主题 =#f5f5f5
    // 白底近白 → 看不见）；这里断言光标元素真实布局出来，且尺寸 = 2px×行高。
    let b = cx
        .debug_bounds("ce-caret")
        .expect("焦点状态下应渲染光标元素");
    assert!(
        b.size.width.as_f32() > 1.0 && b.size.height.as_f32() > 0.0
            && b.origin.y < px(40.),
        "光标应落在第 1 行、宽≥1px、高>0：{b:?}"
    );
}

#[gpui::test]
fn gutter_fixed_while_content_scrolls_horizontally(cx: &mut TestAppContext) {
    // 回归（2026-09-15 用户反馈）：编辑区内容横向滚动时，行号也跟着滚走。
    // 现在行号是编辑区左缘的固定列（`ce-gutter`，独立 List 与文本锁步）——
    // 横向滚动内容后行号列左缘必须纹丝不动，而文本内容必须真的被推走。
    // 测试窗 1920px 宽 → 最长行需远超可视区才有横向可滚量程。
    let long = "一".repeat(600);
    let (host, cx) = open(cx, &format!("{long}\n第二行"));
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let gutter0 = cx
        .debug_bounds("ce-gutter")
        .expect("行号固定列应渲染");
    assert!(
        gutter0.size.width.as_f32() > 0.,
        "行号列应有宽度：{gutter0:?}"
    );
    // 向编辑区中心派发横向滚轮（向右 = 内容左移，正 delta）。事件坐标与
    // `debug_bounds` 同空间（不能用 `window.bounds()`——那是平台坐标）。
    let ed_b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + ed_b.size.width.as_f32() / 2.0),
        px(ed_b.origin.y.as_f32() + ed_b.size.height.as_f32() / 2.0),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(120.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "横向滚动应真正发生（hscroll={hscroll}）");
    let gutter1 = cx.debug_bounds("ce-gutter").expect("行号列仍在");
    assert_eq!(
        gutter0.origin.x,
        gutter1.origin.x,
        "行号列左缘不应随内容横向滚动（{gutter0:?} → {gutter1:?}）"
    );
    assert!(
        gutter1.origin.x.as_f32().abs() < 1.0,
        "行号应贴在编辑区左缘（origin.x={}）",
        gutter1.origin.x.as_f32()
    );
}

#[gpui::test]
fn ime_composition_replaces_marked_text_and_commits(cx: &mut TestAppContext) {
    // 回归：IME 组合曾把每次 `replace_and_mark(None, …)` 追加到旧组合后面
    // （产生 'nn'...垃圾残留），提交后也不清 marked → 下次组合把已提交文本当
    // 旧 marked 再次替换。参照 gpui-component 的组合流：None 区间 = 替换当前
    // marked；普通 `replace_text_in_range` 提交后自动结束组合。
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    cx.update(|window, app| {
        let ed = host.read(app).ed.clone();
        ed.update(app, |ed, cx| {
            ed.replace_text_in_range(None, "prefix ", window, cx);
            // 组合第 1 字：n → ni → 你（每次更新替换旧的 marked）
            ed.replace_and_mark_text_in_range(None, "n", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
            // 提交第 1 字（结束本次组合，marked 清空）
            ed.replace_text_in_range(None, "你", window, cx);
            // 组合第 2 字并提交
            ed.replace_and_mark_text_in_range(None, "h", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "ha", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "好", None, window, cx);
            ed.replace_text_in_range(None, "好", window, cx);
        });
    });
    assert_eq!(editor_text(&host, cx), "prefix 你好");
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), "prefix 你好".len());
    // 提交后再开一次组合，不应把已提交的 "prefix 你好" 当旧 marked 覆盖
    cx.update(|window, app| {
        let ed = host.read(app).ed.clone();
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "x", None, window, cx);
            ed.replace_text_in_range(None, "!", window, cx);
        });
    });
    assert_eq!(editor_text(&host, cx), "prefix 你好!");
}

/// 模拟 shell 右栏预览增量桥（`shell/src/app/sync.rs` A3）：取走 `take_last_edit`，
/// 用编辑区当前文本 `[start, new_end)` 重放替换 `[start, old_end)` 到影子预览串。
fn replay_last_edit_into(
    preview: &mut String,
    host: &Entity<Host>,
    cx: &mut VisualTestContext,
) -> (usize, usize, usize) {
    let (dirty, new_text) = cx.update(|_, app| {
        let ed = host.read(app).ed.clone();
        let dirty = ed
            .update(app, |ed, _| ed.take_last_edit())
            .expect("编辑应记录 last_edit");
        let new_text = ed.read(app).rope().slice(dirty.0..dirty.2).to_string();
        (dirty, new_text)
    });
    preview.replace_range(dirty.0..dirty.1, &new_text);
    dirty
}

#[gpui::test]
fn ime_compose_commit_last_edit_is_physical_range(cx: &mut TestAppContext) {
    // 回归（源码+预览模式 IME 提交残留）：组合期间每次 Atomic 已把组合文本增量同步
    // 进预览；提交时 last_edit 旧实现取组合前锚点区间（2..2），预览桥按它重放
    // `[2..2] -> [2..5]` 会把提交文本追加到残留组合文本后（"ni" + "你" = "你ni"）。
    // 修复 = last_edit 取当前物理替换区间（组合文本 "ni" 2..4 → 提交文本 "你" 2..5）。
    let (host, cx) = open(cx, "ab");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(2));
    settle(cx);

    let mut preview = "ab".to_string();
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "n", None, window, cx);
        });
    });
    replay_last_edit_into(&mut preview, &host, cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
        });
    });
    replay_last_edit_into(&mut preview, &host, cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_text_in_range(None, "你", window, cx);
        });
    });
    let commit_last = replay_last_edit_into(&mut preview, &host, cx);
    assert_eq!(
        commit_last,
        (2, 4, 5),
        "提交的 last_edit 必须是当前物理替换区间（组合文本 \"ni\" 2..4 → \"你\" 2..5），\
         不是组合前锚点 2..2"
    );
    assert_eq!(editor_text(&host, cx), "ab你");
    assert_eq!(
        preview, "ab你",
        "按 last_edit 重放后预览应逐字节等于源码（不得残留组合文本 'ni'）"
    );
    assert_eq!(preview, editor_text(&host, cx));
}

#[gpui::test]
fn ime_compose_same_length_commit_last_edit_is_physical_range(cx: &mut TestAppContext) {
    // 同长度替换/提交：组合文本已是最终提交文本（"你" 2..5 → "你" 2..5），
    // last_edit 物理区间为 (2, 5, 5)；旧实现记组合前锚点 (2, 2, 5) 会让预览重复追加 "你"。
    let (host, cx) = open(cx, "ab");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(2));
    settle(cx);

    let mut preview = "ab".to_string();
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
        });
    });
    replay_last_edit_into(&mut preview, &host, cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
        });
    });
    replay_last_edit_into(&mut preview, &host, cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_text_in_range(None, "你", window, cx);
        });
    });
    let commit_last = replay_last_edit_into(&mut preview, &host, cx);
    assert_eq!(
        commit_last,
        (2, 5, 5),
        "同长度提交的 last_edit 物理区间应为 2..5 → 2..5"
    );
    assert_eq!(editor_text(&host, cx), "ab你");
    assert_eq!(preview, "ab你", "同长度提交后预览不得重复追加组合文本");
    assert_eq!(preview, editor_text(&host, cx));
}

#[gpui::test]
fn ime_compose_commit_over_selection_last_edit_is_physical_range(cx: &mut TestAppContext) {
    // 组合替换非空选区后提交：锚点净旧文本是选区 "xx"（2 字节），但物理提交时
    // 组合文本已被 Atomic 换成 "你"（3 字节）→ last_edit 必须为 2..5 → 2..5
    // （旧实现按锚点净编辑算 old_end=4，会切进 "你" 字节中间）。
    let (host, cx) = open(cx, "abxx");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.set_selection_range(2..4, cx)));
    settle(cx);

    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
        });
    });
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_text_in_range(None, "你", window, cx);
        });
    });
    let commit_last = cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.take_last_edit())
            .expect("提交应记录 last_edit")
    });
    assert_eq!(
        commit_last,
        (2, 5, 5),
        "替换选区组合提交的 last_edit 应为当前物理区间 2..5 → 2..5（不是锚点 2..4）"
    );
    assert_eq!(editor_text(&host, cx), "ab你");
}

#[gpui::test]
fn ime_composition_commit_is_single_undo_group(cx: &mut TestAppContext) {
    // 回归（用户实测「中文一次撤销退回拼音中间态」）：组合每次更新（n→ni→你）逐条
    // 压栈 Atomic + 提交又压一个 Typing → 一次 Ctrl+Z 只退一格/回 "abni" 中间态。
    // 修复 = 组合起点锚定 + 提交时截断合并为单一净事务：一次 Ctrl+Z 整段移除组合。
    let (host, cx) = open(cx, "ab");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(2));
    settle(cx);
    // 模拟组合 n→ni→你 + 提交（组合更新 = Atomic、提交 = Typing，全经 `ime::replace`）。
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "n", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
            ed.replace_text_in_range(None, "你", window, cx);
        });
    });
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab你");
    // 组合提交后：组合期间逐条 Atomic 应已截断（栈上无残留），净事务滞留 pending。
    let (tx_n, pending) = cx.update(|_, cx| {
        let e = host.read(cx).ed.read(cx);
        (e.test_undo_tx_count(), e.test_undo_pending_exists())
    });
    assert_eq!(tx_n, 0, "组合期间逐条 Atomic 应被截断（栈无残留，实测 {tx_n}）");
    assert!(pending, "整段组合应记为单一净事务（pending={pending}）");

    // 一次 Ctrl+Z：整段组合被移除（回到组合前 "ab"，绝不能退回拼音 "abni"）。
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab", "一次撤销应整段移除组合（不是 'abni'）");
    assert!(
        !cx.update(|_, cx| host.read(cx).ed.read(cx).can_undo()),
        "组合移除后已无可撤销内容"
    );
    // 再 Ctrl+Z：已无可撤，文本保持。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab", "已无可撤，文本保持");
    // Ctrl+Y：整段恢复。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab你", "重做应整段恢复组合");
}

#[gpui::test]
fn ime_composition_cancel_leaves_no_undo_unit(cx: &mut TestAppContext) {
    // 组合取消（IME 空替换）：把组合内容删回组合前状态，不留撤销单元、不产生孤儿
    // 事务——取消后 Ctrl+Z 应为 no-op。
    let (host, cx) = open(cx, "ab");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(2));
    settle(cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "n", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "ni", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
            // 取消：空替换把组合内容删回 "ab"。
            ed.replace_and_mark_text_in_range(None, "", None, window, cx);
        });
    });
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab", "取消后回到组合前文本");
    assert!(
        !cx.update(|_, cx| host.read(cx).ed.read(cx).can_undo()),
        "组合取消后无撤销单元"
    );
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(editor_text(&host, cx), "ab", "取消后 Ctrl+Z 应为 no-op");
}

#[gpui::test]
fn ime_compose_cancel_over_selection_restores_text(cx: &mut TestAppContext) {
    // 评审缺陷 A：组合**替换了非空选区**后取消，原选区文本被永久丢弃（旧 cancel 只
    // `apply_edit_synced("")` + `truncate_to`，栈空不可撤销）。修复 = 重建一条净删除
    // 撤销单元：取消后一次 Ctrl+Z 应把原选区文本整段找回（对齐 WYSIWYG finish 的
    // `text != pre_text` 重建 delete 单元）。
    let (host, cx) = open(cx, "abxx");
    focus(&host, cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, _| ed.set_caret_to(2));
    settle(cx);
    // 选中 "xx"（2..4），组合替换选区 → 空 Atomic 取消。
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.set_selection_range(2..4, cx)));
    settle(cx);
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "你", None, window, cx);
            ed.replace_and_mark_text_in_range(None, "", None, window, cx);
        });
    });
    settle(cx);
    // 取消后组合文本被清掉（选区暂未还原）——但必须可撤销找回。
    assert_eq!(editor_text(&host, cx), "ab", "取消应清掉组合文本");
    assert!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).can_undo()),
        "替换选区后取消必须有撤销单元（否则原选区 'xx' 永久丢失、undo 无处找回）"
    );
    // 一次 Ctrl+Z：整段找回原选区文本 "xx"。
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    assert_eq!(
        editor_text(&host, cx),
        "abxx",
        "一次撤销应找回原选区文本 'xx'（不得仍为 'ab' 丢数据）"
    );
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.range(), 2..4, "撤销后选区应恢复到组合前 (2..4)");
}

#[gpui::test]
fn ime_new_selected_range_is_relative_to_marked_text(cx: &mut TestAppContext) {
    // 回归 1（崩溃）：`new_selected_range` 曾被当「文档绝对 UTF-16 偏移」→ 光标
    // 跳到文档开头附近，落点多字节字符中间时后续插入触发
    // `byte index is not on a char boundary` panic（buffer.rs apply_edit）。
    // 回归 2（跳开头）：同一根因让大文档任意位置输入中文时插入位置跑回文首。
    let (host, cx) = open(cx, "一二三四五");
    let ed = cx.update(|_, app| host.read(app).ed.clone());
    // 光标移到文末（第 5 字后，字节 15）
    ed.update(cx, |ed, _| ed.set_caret_to(15));
    // 文末开始组合 "ni"，IMS 光标停在组合内第 1 个 UTF-16 单元后（相对 1..1）
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "ni", Some(1..1), window, cx);
        });
    });
    // 光标 = 文末 + 组合内偏移 1 单元（"n"=1 字节）→ 16，绝不能跳回文档开头
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), 15 + 1, "光标应停在组合内相对位置而非文档开头");
    assert_eq!(editor_text(&host, cx), "一二三四五ni");
    // 再输一次组合，替换 marked、不崩溃、光标仍在组合内
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_and_mark_text_in_range(None, "你i", Some(1..1), window, cx);
        });
    });
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), 15 + "你".len(), "光标应停在组合内 '你' 之后");
    assert_eq!(editor_text(&host, cx), "一二三四五你i");
    // 提交
    cx.update(|window, app| {
        ed.update(app, |ed, cx| {
            ed.replace_text_in_range(None, "你", window, cx);
        });
    });
    assert_eq!(editor_text(&host, cx), "一二三四五你");
    let sel = editor_selection(&host, cx);
    assert_eq!(sel.head(), 15 + "你".len());
}

#[gpui::test]
fn cjk_long_line_does_not_narrow_content_width(cx: &mut TestAppContext) {
    // 回归（用户实测）：纯中文长行曾因「字符数×等宽」低估字形宽 → 行宽小于真实
    // 文本宽 → StyledText 行内折行 → 行号错位、点下一行文本重叠。
    // 现在宽度按「宽度单位」计，内容宽必须 ≥ 真实最宽行的整形宽（即不会折行）。
    let cjk = "一".repeat(200); // 200 全角字 = 400 格 = 600 字节
    let (host, cx) = open(cx, &format!("{cjk}\n第二行"));
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _, _) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let content_w = cx.update(|_, cx| ed.read(cx).test_content_w_px());
    // 真实整形宽（行内末字边界 x，byte_col=600 = 行尾）
    let shaped = cx.update(|window, cx| {
        ed.read(cx)
            .test_char_boundary_x(window, 0, 200 * 3)
    });
    assert!(
        content_w >= shaped - 1.0 && content_w >= 400.0 * cw - 1.0,
        "内容宽应 ≥ 真实最宽行（content={content_w:.1} shaped宽={shaped:.1} 400×charw={:.1}）",
        400.0 * cw
    );
}

#[gpui::test]
fn gutter_scroll_locked_to_text_scroll(cx: &mut TestAppContext) {
    // 回归（用户实测）：滚轮滚动时行号「翻动/闪烁」——旧实现是每次 render 手工按
    // `logical_scroll_top` 重建行号叠层，与 List 行绘制不同步。现在行号列是独立的
    // 第二个 `List`（独立 ListState），由 `sync_gutter_scroll` 与文本区逐帧锁步。
    let text = (1..=100).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (t0, g0) = (
        cx.update(|_, cx| ed.read(cx).test_text_scroll_top()),
        cx.update(|_, cx| ed.read(cx).test_gutter_scroll_top()),
    );
    assert_eq!(t0, g0, "初始行号应与文本对齐（{t0:?} vs {g0:?}）");
    // 向下滚 6 格（每格 3 行 ≈ 3×行高）
    let ed_b = cx.debug_bounds("code-editor").expect("编辑器应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + 100.),
    );
    for _ in 0..6 {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-30.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        settle(cx);
    }
    let (t1, g1) = (
        cx.update(|_, cx| ed.read(cx).test_text_scroll_top()),
        cx.update(|_, cx| ed.read(cx).test_gutter_scroll_top()),
    );
    assert!(t1.0 > t0.0, "应已向下滚动（{t0:?} → {t1:?}）");
    assert_eq!(t1, g1, "滚动后行号应与文本锁步一致（{t1:?} vs {g1:?}）");
}

#[gpui::test]
fn empty_line_typing_keeps_hscroll_zero(cx: &mut TestAppContext) {
    // 回归（用户实测）：大文档里「空行输入内容时，界面会突然往右弹，然后又弹回」。
    // 根因：`reveal_caret` 横向分支在 col < margin 时把 hscroll 设成 col（逐字左移
    // 内容），等到 col=4 越过 margin 后走 col-right_edge 又 saturating 回 0 →
    // 每 4 个字符一次「往右弹又弹回」。修复：左缘 reveal 目标 = col-margin（col<margin
    // 时为 0，不动），右缘逻辑不变。
    // 文档含超长行以撑起横向量程（content_w > 视口）——否则 hscroll 量程为 0，
    // 弹跳被量程夹掉不可见。
    let text = "x".repeat(600) + "\n\n短行";
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let max0 = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(max0 > 0., "超长行应撑起横向量程（max={max0}）");
    // 光标放到空行（行 1，0 基）行首
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(1, 0));
    ed.update(cx, |ed, _| ed.set_caret_to(off));
    settle(cx);
    let h0 = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert_eq!(h0, 0., "空行(未横向滚动)初始 hscroll 应为 0");
    // 连续输入超 margin 个字符（跨过 0..3 的左缘 margin 区）→ hscroll 保持 0
    for c in "abcde".chars() {
        ed.update(cx, |ed, cx| ed.insert_text(&c.to_string(), cx));
        settle(cx);
        let h = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
        assert_eq!(h, 0., "空行输入 {c} 后不应触发横向滚动（hscroll={h}）");
    }
}

#[gpui::test]
fn hscroll_max_shrinks_after_deleting_widest_content(cx: &mut TestAppContext) {
    // 回归（用户实测）：横向滚动条拉到最右 → 末尾追加超宽内容（量程变大）→
    // 删除后量程不缩回。方案 A+B：删除置脏后（量程可见 + 首次/节流）精确重算使
    // max_line_units 收敛，render 再把 h_handle 夹回新量程——不逐键 O(n)。
    let (host, cx) = open(cx, "start\nline2");
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let base_max = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    // 光标移到文末，追加 600 个 x 的超宽内容
    let len = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string().len());
    ed.update(cx, |ed, _| ed.set_caret_to(len));
    let wide = "x".repeat(600);
    ed.update(cx, |ed, cx| ed.insert_text(&wide, cx));
    settle(cx);
    let wide_max = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        wide_max > base_max + 1.0,
        "追加超宽内容后量程应增大（{base_max} → {wide_max}）"
    );
    // 撤销 = 删除刚追加的超宽内容 → 量程应缩回
    let w = window_handle(cx);
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    settle(cx);
    let shrunk_max = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        shrunk_max <= base_max + 1.0,
        "删除超宽内容后量程应缩回（wide={wide_max} → shrunk={shrunk_max}，base={base_max}）"
    );
}

#[gpui::test]
fn hscroll_range_is_exact_not_quantized_and_reaches_content_end(cx: &mut TestAppContext) {
    // 回归（P7 治本）：历史补丁把横向量程按 64px 向上量化（每 ~8 字符一档），量程
    // 最多比真实内容宽多 63px → 滚到“真底”后内容右缘停在可视区末端左侧一段空白，
    // 且最宽行末尾输入要依赖「64px 量化 + 120ms 冷却」量程才不坍缩。
    // 现状：量程 = 容器**实测** `h_handle.max_offset().x` =（Buffer O(1) 精确的最宽行
    // 宽 − 文本区可视宽）+ **固定过滚带**（行溢出即给：可视宽 20%、至少 12 列，用户工作
    // 区「滚远点」需求），不量化：滚到最右可越过行尾露出过滚余量（不缺内容），量程随
    // 最宽行逐字符精确变化（无 64px 一档突跳、不闪烁）。
    let text = "x".repeat(400) + "\n短行";
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let cw = cx.update(|_, cx| ed.read(cx).test_metrics().0).max(1.0);
    // 用实际布局出的文本区可视宽（`ce-harea` = 编辑区宽 − 行号列宽）做基准，
    // 不依赖测试窗硬编码宽度。
    let harea_w = cx
        .debug_bounds("ce-harea")
        .expect("文本区容器应渲染")
        .size
        .width
        .as_f32();
    let expected_exact = (400.0 * cw).max(harea_w) - harea_w;
    assert!(expected_exact > 0., "超宽行应撑起横向量程（expected={expected_exact:.1}）");
    let overscroll = (harea_w * 0.2).max(12.0 * cw); // 行溢出即给固定过滚余量（与 render.rs 同式）
    let max_x = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        (max_x - (expected_exact + overscroll)).abs() < 2.0,
        "横向量程 = 真实宽−可视宽+过滚带（无 64px 量化上浮）：max={max_x:.1} 精确={:.1} 过滚带={overscroll:.1}",
        expected_exact + overscroll
    );
    // 滚到最右（真实轮齿距事件）→ 应停在量程末端：行尾内容距可视区右缘 = 过滚带
    // （有意「滚远点」，非旧量化那种不可控空白：right=可视−63px）。
    let ed_b = cx.debug_bounds("code-editor").expect("编辑器应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + 30.),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(1_000_000.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let h = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(
        (h - max_x).abs() < 4.0,
        "滚到最右应停在量程末端（h={h:.1} max={max_x:.1}）"
    );
    let right = 400.0 * cw - h; // 行内最右字符距可视区左缘
    assert!(
        (right - (harea_w - overscroll)).abs() < 8.0,
        "滚到底后行尾内容距可视右缘应=过滚带（right={right:.1} 期望={:.1} harea_w={harea_w:.1}）",
        harea_w - overscroll
    );
    // 最宽行末尾继续输入：量程应逐字符精确增长（= 10×格宽），不是 64px 一档突跳。
    ed.update(cx, |ed, _| ed.set_caret_to(400));
    for _ in 0..10 {
        ed.update(cx, |ed, cx| ed.insert_text("x", cx));
    }
    settle(cx);
    let max2 = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    let grown_exact = expected_exact + overscroll + 10.0 * cw;
    assert!(
        (max2 - grown_exact).abs() < 3.0,
        "最宽行末尾打字量程应逐字符精确增长（max2={max2:.1} expected={grown_exact:.1}）"
    );
}

#[gpui::test]
fn click_near_line_start_keeps_horizontal_scroll(cx: &mut TestAppContext) {
    // 回归（用户实测）：点击行首/前几个字符曾把内容强行拉去最左（内容左右晃动）。
    // 根因：鼠标点击也走 `reveal_caret` 的横向 margin 规则（col<margin → hscroll=col）。
    // 现在点击/拖动只做竖向 reveal，横向滚动只能由键盘/输入/滚轮驱动。
    let long = "x".repeat(600);
    let (host, cx) = open(cx, &format!("short\n{long}"));
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (_, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    // 先横向滚到右侧
    let ed_b = cx.debug_bounds("code-editor").expect("编辑器应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + lh * 0.5),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(400.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let before = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(before > 0., "应先横向滚动（before={before}）");
    // 点击短行行首（空白处/首个字符）——不得把内容拖回最左
    let y = px(lh * 0.5);
    let x = px(gutter + 2.0);
    let mods = Modifiers::default();
    cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
    settle(cx);
    let after = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(
        after.abs() >= before - 0.1,
        "点击不应重置横向滚动（before={before} → after={after}）"
    );
    // 空白行同样不应重置
    let blank_y = px(lh * 2.5);
    cx.simulate_mouse_move(point(x, blank_y), MouseButton::Left, mods);
    cx.simulate_mouse_down(point(x, blank_y), MouseButton::Left, mods);
    cx.simulate_mouse_up(point(x, blank_y), MouseButton::Left, mods);
    settle(cx);
    let after2 = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(
        after2.abs() >= before - 0.1,
        "点击行首空白也不应重置横向滚动（{before} → {after2}）"
    );
}

#[gpui::test]
fn typing_long_cjk_keeps_caret_visible(cx: &mut TestAppContext) {
    // 回归（用户实测）：内容超出窗口后，新输入不可见（光标没跟随）。
    // 根因：横向 reveal 用「字符列」，中文每字占 2 格 → 少滚一半。改按「宽度单位」
    // 列后，中文长行光标会滚回可视区。
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _, _gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let visible = cx.update(|_, cx| ed.read(cx).test_visible_chars());
    // 打远超可视格的中文（400 字 = 800 格）
    cx.simulate_keystrokes(&"你".repeat(400));
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "超窗输入应自动横向滚到光标处（hscroll={hscroll}）");
    // 光标近似 x（单位列 800 格）× 格宽 − 已滚像素应落在可视区 [0, 可视格×格宽]
    let caret_x_approx = 800.0 * cw;
    let visible_px = (visible.saturating_sub(4)) as f32 * cw;
    assert!(
        caret_x_approx - hscroll <= visible_px + cw * 2.0
            && caret_x_approx - hscroll + cw >= 0.0,
        "光标应滚回可视区（caret_x={caret_x_approx:.0} hscroll={hscroll:.0} 可视≈{visible_px:.0}）"
    );
}

#[gpui::test]
fn hscroll_bar_max_tracks_content_growth(cx: &mut TestAppContext) {
    // 回归（用户实测）：底部横向滚动条不随内容变化。量程应跟随 content_w_px 增长。
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let max0 = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(max0 == 0., "短内容量程应为 0（max0={max0}）");
    // 输入超过可视宽度 → content_w_px 增长 → 量程应 > 0
    cx.simulate_keystrokes(&"x".repeat(400));
    settle(cx);
    let max1 = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        max1 > 0.,
        "内容变宽后横向滚动条量程应 > 0（max1={max1}）"
    );
    // 追加更长 → 量程继续增长
    cx.simulate_keystrokes(&"x".repeat(400));
    settle(cx);
    let max2 = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    assert!(
        max2 > max1 + 1.0,
        "更宽内容应让量程继续增长（{max1} → {max2}）"
    );
}

#[gpui::test]
fn hscroll_tail_reachable_after_real_width_grows(cx: &mut TestAppContext) {
    // 回归（用户实测）：第 16 行长注释真实整形宽 > 估算 `max_line_units×char_width`，
    // 只靠估算 `content_w_px` 会低估 → 行元素在 content_w_px 处硬裁，横向滚动到最右仍
    // 看不到结尾（`...8124` 被裁成 `81`）。处置：过滚带——行溢出可视区即给估算 floor
    // 追加固定过滚余量（`+ overscroll`），尾部必然可滚达。判别式（纯过滚带通道，无注入、
    // 无真实宽捕获）：内容宽 > 估算宽（撤掉 render.rs `+ overscroll` 即红），且量程最右端
    // = 估算宽 + 过滚带（行尾可滚达、还有一段额外滚动行程，字面「滚远点」）。
    let (host, cx) = open(cx, &"x".repeat(400));
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let cw = cx.update(|_, cx| ed.read(cx).test_metrics().0).max(1.0);
    // 估算 floor = 400 字符 × 格宽（`max_line_units` 与 `test_metrics` 同口径）。
    let raw_est = 400.0 * cw;
    // 内容宽 = 估算 + 过滚带（行溢出即给）；量程 = 内容宽 − 文本区可视宽 → 反推 harea。
    let content_w = cx.update(|_, cx| ed.read(cx).test_content_w_px());
    let max = cx.update(|_, cx| ed.read(cx).test_hscroll_max_px());
    let harea = content_w - max;
    assert!(max > 0., "长内容应产生横向量程（max={max}）");
    // 判别 1：过滚带让内容宽超出估算 floor（撤掉 render.rs `+ overscroll` → content_w ==
    // raw_est → 本断言红）。短内容（不溢出）不加过滚带 → 不产生幻影量程。
    assert!(
        content_w > raw_est,
        "过滚带应使内容宽 > 估算宽（content_w={content_w:.1} raw_est={raw_est:.1}，撤 `+ overscroll` 即红）"
    );
    // 判别 2：量程最右端（`max_offset + 视口` = 用户实际能滚到的最远像素）应等于
    // 估算宽 + 过滚带——行尾可滚达且留出额外滚动行程。
    let overscroll = (harea * 0.2).max(12.0 * cw); // 与 render.rs 同式
    assert!(
        (max + harea - (raw_est + overscroll)).abs() < 3.0,
        "量程最右端应 = 估算宽 + 过滚带（max+harea={:.1} 期望={:.1}）",
        max + harea,
        raw_est + overscroll
    );
}

#[gpui::test]
fn vertical_range_stays_healthy_while_typing_in_widest_line(cx: &mut TestAppContext) {
    // 回归（用户实测）：在最宽长行末尾持续输入时，纵向滚动条“突然变长又变短”。
    // 旧根因：内容宽逐键变化 → gpui List 布局宽度变化时清空全部 size_hint →
    // 依赖 `max_offset_for_scrollbar()` 的量程坍缩，`ensure_uniform_hint` 的 120ms
    // 冷却又会阻止持续打字时的自愈（量程一直缩成极小）；曾用「64px 量化」临时绕开。
    // 现状（P7 治本）：纵向量程 = 确定性像素模型（`list_max_offset` = 全文行数 ×
    // 行高 − 视口），与 gpui 换宽清 size_hint 无关；量程恒健康，**无需冷却、无需
    // 量化**——持续输入最宽行末尾，量程立即正确（也无需 sleep 等自愈）。
    let mut text = "x".repeat(10000);
    for i in 1..=500 {
        text.push_str(&format!("\nline{i}"));
    }
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let healthy = cx.update(|_, cx| host.read(cx).ed.read(cx).list_max_offset());
    assert!(healthy > 6000., "初始纵向量程应健康（{healthy}）");
    // 光标移到最宽行（第 1 行）末尾
    ed.update(cx, |ed, _| ed.set_caret_to(10000));
    // 持续输入 80 字符（跨大量 64px 粒度）：量程必须始终健康（无坍缩、无冷却期）。
    for _ in 0..80 {
        ed.update(cx, |ed, cx| ed.insert_text("x", cx));
        settle(cx);
    }
    // 立即断言（不等任何冷却）——确定性量程随内容即时正确。
    let after = cx.update(|_, cx| host.read(cx).ed.read(cx).list_max_offset());
    assert!(after > 6000., "持续输入后纵向量程应保持健康（{after}）");
}

#[gpui::test]
fn reveal_keeps_caret_visible_while_typing_in_long_line(cx: &mut TestAppContext) {
    // 回归（用户实测）：长行末尾持续输入时「横向滚动条算错，最新内容看不见」。
    // 根因：`reveal_caret` 把带 +8 估算余量的 visible_chars 当真实可视格数 → 光标被
    // 滚到真实右缘之外 ~4 格（实测 screen=1911 > 视口1883）。修复：先减掉 +8 余量。
    let mut text = "x".repeat(10000);
    for i in 1..=500 {
        text.push_str(&format!("\nline{i}"));
    }
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let viewport_px = 1920.0 - gutter; // 测试窗 1920 宽
    ed.update(cx, |ed, _| ed.set_caret_to(10000));
    for _ in 0..60 {
        ed.update(cx, |ed, cx| ed.insert_text("x", cx));
        settle(cx);
        let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
        let caret_units = cx.update(|_, cx| host.read(cx).ed.read(cx).test_caret_units());
        let screen = caret_units as f32 * cw - hscroll;
        assert!(
            (0.0..=viewport_px + 0.5).contains(&screen),
            "光标应滚回可视区（screen={screen:.0} ≤ 视口{viewport_px:.0}）"
        );
    }
}

#[gpui::test]
fn scroll_range_survives_width_change(cx: &mut TestAppContext) {
    // 回归（2026-09-15 实机）：gpui 在宽度变化时清空全部 size_hint，未测条目高度按
    // 0 计 → 依赖 `max_offset_for_scrollbar()` 的量程坍缩、滚动条量程失真。
    // 现状（P7 治本）：纵向量程 = 确定性像素模型（`list_max_offset` = 全文行数 ×
    // 行高 − 视口），与 gpui 换宽清 size_hint **无关**；已删除 `ensure_uniform_hint`
    // 的 120ms 换宽冷却——换宽后量程**立即**健康，无需等冷却自愈。
    let text = (1..=300)
        .map(|i| format!("第{i}行"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    // 横向内容宽度跟随窗口宽（短文档 content=avail_w），换宽让 gpui List 清空全部
    // size_hint 也无所谓——量程是确定性 `reach_px`，resize 落定即正确（不等冷却）。
    fn reflow_and_assert(host: &Entity<Host>, cx: &mut VisualTestContext, w: f32) -> f32 {
        cx.simulate_resize(size(px(w), px(600.)));
        // 多 pump 几帧等 viewport_bounds 布局落定，但不 sleep：无冷却可等。
        settle(cx);
        let m = cx.update(|_, cx| host.read(cx).ed.read(cx).list_max_offset());
        assert!(m > 1000., "换宽后量程应立即健康（m={m:.1} w={w}）");
        m
    }
    let mut last_max = reflow_and_assert(&host, cx, 300.);
    assert!(
        last_max > 1000.,
        "首次渲染量程应接近 300 行（last_max={last_max:.1}）"
    );
    // 再换两次宽 → 量程保持健康（无冷却依赖）。
    for w in [440., 520.] {
        last_max = reflow_and_assert(&host, cx, w);
    }
    let lh = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1);
    let pad = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bottom_pad_px());
    assert!(
        (last_max - (300.0 * lh + pad - 600.0)).abs() < lh * 4.,
        "量程应≈300×行高+底部预留−视口高（{last_max:.1} vs {:.1}）",
        300.0 * lh + pad - 600.0
    );
}

// ---------------------------------------------------------------------------
// 粘贴/列表窗口（回归：空标签粘贴只显示首行）
// ---------------------------------------------------------------------------

#[gpui::test]
fn empty_new_tab_paste_not_collapsed_to_first_row(cx: &mut TestAppContext) {
    // 回归（用户实测「新建空标签 → 粘贴多行 → 编辑器只显示第一行」）：
    // `CodeEditor::new` 建空标签时 ListState 若按 `row_count`(1) 初始化，则固定窗口
    // 虚拟化从未建立（`resync_list` 只在 set_text/开文件/撤销重做时重置为
    // `LIST_WINDOW_ROWS`）；`apply_desired_to_window` 的「窗口覆盖」判定又会误判
    // 无需补建 → 粘贴 300 行后列表仍只有 1 项 → `list()` 只渲染首行。
    // 修复：`new()` 直接以固定窗口 `LIST_WINDOW_ROWS` 初始化。
    use config::limits::EDITOR_LIST_PROVISIONAL_ROWS as WINDOW;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let cx: &mut VisualTestContext = cx;
    settle(cx);
    let win0 = cx.update(|_, cx| host.read(cx).ed.read(cx).test_list_window_len());
    assert_eq!(
        win0, WINDOW,
        "空标签首帧 ListState 就应为固定窗口 {WINDOW} 项（而不是 1 项）"
    );
    // 粘贴 300 行多行文本。
    let text = (0..300).map(|i| format!("line{i}")).collect::<Vec<_>>().join("\n");
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    ed.update(cx, |ed, cx| ed.paste_text(&text, cx));
    settle(cx);
    let (lc, vis, win, sic) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.line_count(),
            ed.test_folds().visual_line_count(),
            ed.test_list_window_len(),
            ed.test_scroll_item_count(),
        )
    });
    assert_eq!(lc, 300, "数据行数应完整");
    assert_eq!(vis, 300, "视觉行数应完整");
    assert!(sic >= vis, "滚动量程应覆盖全部视觉行（sic={sic} vis={vis}）");
    assert_eq!(
        win, WINDOW,
        "粘贴后固定窗口条目数应保持 = {WINDOW}（实际 {win}）——否则只渲染首行"
    );
}

/// P1-4 守卫（对齐 `fill_place` 的 checked_sub）：`build_rows` 的 `hl_lines[logical-lo_l]`
/// 裸下标在折叠映射异常（logical < lo_l → usize 下溢）时会 panic。正常态 `logical_row`
/// 单调、映射一致，下溢不可触达——本测试用「窗口跨折叠隐藏区 + 窗口顶恰为折叠首行」的
/// 合法折叠夹具走真实 `build_rows`（markdown 路径规避帧外 RAF），锁「不 panic + 行数
/// 正确 + 隐藏行不泄漏」，作为该守卫的回归护栏（防未来 `folds` 映射不一致踩裸下标）。
#[gpui::test]
fn build_rows_fold_window_no_panic(cx: &mut TestAppContext) {
    let text = (0..40)
        .map(|i| format!("line{i:02} fn f{i}() {{  }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // markdown 路径（md_decor 不经 syntect「分片补色 + RAF」，帧外直调安全）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_language(Some("markdown"))));
    // 折叠逻辑行 [5,10)：隐藏 6..9，保留首行 5。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_set_fold(5, 10)));
    let vcount = cx.update(|_, cx| ed.read(cx).test_folds().visual_line_count());
    assert_eq!(vcount, 36, "折叠 [5,10) 隐藏 4 行 → 40-4=36");

    // 窗口跨折叠首行：视觉 4..=13（隐藏区塌缩为折叠首行，逻辑映射跳段）。
    let rows = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 4, 13))
    });
    assert_eq!(rows.len(), 10, "窗口 4..=13 应输出 10 行");
    // 折叠首行（视觉 5）= 逻辑行 5 自身。
    assert_eq!(rows[1].0, "line05 fn f5() {  }", "折叠首行渲染为逻辑行 5");
    // 隐藏体 6..9 不得泄漏进视觉行输出（塌缩后跳过）。
    for (t, _) in &rows {
        for h in 6..=9 {
            let prefix = format!("line{h:02} ");
            assert!(!t.starts_with(&prefix), "隐藏行 {h} 不得泄漏：{t}");
        }
    }
}

// ---------------------------------------------------------------------------
// M5-B2-3 行级缓存：无编辑滚动多帧后渲染不变 / 编辑后缓存失效
// ---------------------------------------------------------------------------

#[gpui::test]
fn row_cache_reuses_scrolled_rows_and_invalidates_on_edit(cx: &mut TestAppContext) {
    // M5-B2-3：`build_rows` 行级缓存——滚动帧只物化新进窗口的行。重连线序断言：
    // 1) 无编辑滚动多帧后，重叠行渲染（文本 + 样式段）逐位不变且命中缓存（浅复用）；
    // 2) 编辑行 20 后仅该行 LineKey 变化（重物化反映新文本），未受影响行（行 10..19、
    //    21..60）键不变继续命中缓存。
    let text = (0..200)
        .map(|i| format!("line{i:03} fn f{i}() {{ let v = {i}; // {i} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 让编辑走真实 syntect 编辑增量路径（无语法时无行修订概念，RowCache 缓存复用判别失真）。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_language(Some("rust"))));
    settle(cx);

    // 帧 1：窗口 A = 逻辑行 0..50（真实 build_rows 路径，与 render 一帧同源）。
    let a = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 50))
    });
    assert_eq!(a.len(), 51, "窗口 A 应含 51 行");

    // 帧 2：无编辑滚动 +10 行 → 窗口 B = 10..60。
    let hits0 = cx.update(|_, cx| ed.read(cx).test_row_cache().0);
    let b = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 10, 60))
    });
    let hits1 = cx.update(|_, cx| ed.read(cx).test_row_cache().0);

    // 无编辑滚动多帧后渲染不变：B 与 A 重叠的行（10..49）逐位一致。
    for i in 10..50 {
        assert_eq!(b[i - 10].0, a[i].0, "滚动复用行文本应逐位一致（行 {i}）");
        assert_eq!(b[i - 10].1, a[i].1, "滚动复用行样式应逐位一致（行 {i}）");
    }
    // 滚动帧只物化新进窗口的行：41 行重叠应基本全命中（而非整窗重物化）。
    assert!(
        hits1 - hits0 >= 40,
        "无编辑滚动应大量复用缓存（hits {hits0} → {hits1}）"
    );

    // 帧 3：编辑窗口内的行 20 → 仅行 20 的 LineKey 变化 → 行 20 重物化反映新文本，
    // 未受影响行（prefix 10..19 / suffix 21..60）键不变继续命中缓存。保留生产规模
    // 51 行窗口 [10,60]：编辑增量走 Quick（编辑/滚动预算均为 160 行/128KiB，容 51 行；
    // 若收紧到更小行数预算则转 fill，下方可见行被重置/丢色，命中数断言红）。
    let off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(20, 4));
    cx.update(|_, cx| {
        ed.update(cx, |ed, cp| {
            ed.set_caret_to(off);
            ed.insert_text("X", cp);
        })
    });
    let hits_before_edit = cx.update(|_, cx| ed.read(cx).test_row_cache().0);
    let c = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 10, 60))
    });
    let hits_after_edit = cx.update(|_, cx| ed.read(cx).test_row_cache().0);
    assert_eq!(c.len(), 51);
    assert!(
        c[10].0.contains('X'),
        "编辑后窗口行 20 应反映新文本（缓存未吞编辑）: {:?}", c[10].0
    );
    // 51 行窗口中只有行 20 重物化，其余 50 行应命中缓存（不是整窗失效/逐帧 fill 重置）。
    assert!(
        hits_after_edit - hits_before_edit >= 50,
        "编辑行 20 后未受影响行应继续命中 RowCache（hits {hits_before_edit} → {hits_after_edit}）"
    );
    // 未编辑行（行 10 / 22）文本不受编辑影响：缓存复用不引入失真。
    assert_eq!(c[0].0, b[0].0, "未编辑行文本不应漂移（行 10）");
    assert_eq!(c[12].0, b[12].0, "未编辑行文本不应漂移（行 22）");
}

/// 行级不可变样式存储：稳定连续帧同一可见窗口直接复用 `Rc` 样式/行缓存——不新增
/// 样式转换、不重算括号覆色、不做整向量比较。
#[gpui::test]
fn style_line_store_reuses_stable_window_without_conversions(cx: &mut TestAppContext) {
    let text = (0..12)
        .map(|i| format!("fn f{i}() {{ let v = {i}; // c{i} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    let snap1 = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 10))
    });
    let (hits1, conv1, merges1) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let compares1 = cx.update(|_, cx| ed.read(cx).test_row_cache_vector_compares());
    assert!(conv1 >= 11, "首帧应逐行转换可见样式（实际 {conv1}）");
    assert_eq!(compares1, 0, "RowCache 不得做整向量样式比较");

    let snap2 = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 10))
    });
    let (hits2, conv2, merges2) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let compares2 = cx.update(|_, cx| ed.read(cx).test_row_cache_vector_compares());
    assert_eq!(snap1, snap2, "稳定连续帧渲染样式应逐位一致");
    assert_eq!(conv2, conv1, "稳定帧不得新增样式转换（conversion {conv1} → {conv2}）");
    assert_eq!(merges2, merges1, "稳定帧不得重算括号覆色合并");
    assert!(hits2 > hits1, "稳定帧应命中样式存储复用（hits {hits1} → {hits2}）");
    assert_eq!(compares2, 0, "稳定帧仍不得出现整向量比较");
}

/// 编辑一行：仅受影响行样式/行缓存失效，未受影响行（prefix/suffix）复用。
#[gpui::test]
fn style_line_store_edit_invalidates_only_affected_line(cx: &mut TestAppContext) {
    let text = (0..20)
        .map(|i| format!("fn f{i}() {{ let v = {i}; // c{i} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    let before = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 19))
    });
    let (hits0, conv0, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());

    let off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(5, 3));
    cx.update(|_, cx| {
        ed.update(cx, |ed, cp| {
            ed.set_caret_to(off);
            ed.insert_text("X", cp);
        });
    });
    let after = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 19))
    });
    let (hits1, conv1, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert!(after[5].0.contains('X'), "编辑行应反映新文本");
    for i in 0..20 {
        if i != 5 {
            assert_eq!(after[i], before[i], "未受影响行 {i} 渲染应逐位不变");
        }
    }
    assert!(
        conv1 - conv0 <= 2,
        "编辑一行只应转换受影响邻域（conversion {conv0} → {conv1}，不得整窗失效）"
    );
    assert!(
        hits1 - hits0 >= 18,
        "未受影响行应继续命中 RowCache（hits {hits0} → {hits1}）"
    );
    assert!(
        hits1 - hits0 >= 13,
        "未受影响行应继续命中 RowCache（hits {hits0} → {hits1}）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_row_cache_vector_compares()),
        0,
        "RowCache 必须按修订键探测，不做整向量比较"
    );
}

/// 分片补色：首帧零解析跳过 → 逐帧填充只转换新着色行（旧前缀复用），补满后最终样式
/// 与同步解析参考编辑器逐位一致。
#[gpui::test]
fn style_line_store_deferred_fill_updates_and_matches_reference(cx: &mut TestAppContext) {
    let text = (0..120)
        .map(|i| format!("fn f{i}() {{ let v: u32 = {i}; // c{i} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    let (_, conv_base, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let fill_step = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            ed.update(cx, |ed, _| ed.test_fill_step(0, 80, 0))
        })
    };
    // 首帧零解析（首块刚挂载）：不转换任何样式。
    let (r0, done0) = fill_step(cx);
    assert_eq!(r0, (0, 0), "首帧零解析跳过不分片真颜色");
    assert!(!done0);
    let (_, conv_skip, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_eq!(conv_skip, conv_base, "首帧零解析不得转换样式");

    let (r1, done1) = fill_step(cx);
    assert_eq!(r1.0, 0, "第二步从可见顶开始补色");
    assert!(r1.1 > 0, "第二步应有着色前缀");
    assert!(!done1);
    let (_, conv_step1, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert!(
        conv_step1 > conv_skip,
        "分片补色应把新着色行写入样式存储（{conv_skip} → {conv_step1}）"
    );
    let (r2, done2) = fill_step(cx);
    assert!(r2.1 > r1.1, "同窗口推进有色前缀应变长");
    let (_, conv_step2, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let newly_colored = r2.1.saturating_sub(r1.1) + 1;
    assert!(
        conv_step2 - conv_step1 <= newly_colored,
        "分片推进只应转换新着色行（旧行复用；delta={} new={}）",
        conv_step2 - conv_step1,
        newly_colored
    );
    let mut done = done2;
    // 恢复预算：32 行/64KiB 每帧 → 81 行窗口需 3 步（若收紧到 8 行/帧才需 ~11 步），
    // 上限 8 步留余量。
    for _ in 0..8 {
        if done {
            break;
        }
        let (_, d) = fill_step(cx);
        done = d;
    }
    assert!(done, "多步推进后应整窗覆盖");

    let filled = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 80))
    });
    assert!(
        filled.iter().filter(|(_, s)| !s.is_empty()).count() > 40,
        "补满后窗口绝大多数行应有真颜色"
    );

    // 参考编辑器：同一文本 + 同一语言走同步整窗解析 → 最终样式逐位一致。
    let (host2, cx) = open(cx, &text);
    let ed2 = cx.update(|_, cx| host2.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed2.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    let reference = cx.update(|window, cx| {
        ed2.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 80))
    });
    assert_eq!(filled, reference, "分片补色最终样式应与同步解析逐位一致");
}

/// 括号字符表变化（清空 / 编辑后扫描落地）推进括号覆色修订：合并样式失效重算，
/// 无旧配色残留。
#[gpui::test]
fn bracket_style_revision_invalidates_merged_styles_on_scan_landing(cx: &mut TestAppContext) {
    let text = "fn a() {\n    let x = (1);\n}\n";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let snapshot = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
        })
    };
    let (_, _, merges1) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let (_, brev1) = cx.update(|_, cx| ed.read(cx).test_style_revs());
    let s1 = snapshot(cx);
    assert!(
        s1[1].1.iter().any(|(_, st)| st.color.is_some()),
        "初始括号扫描应产出括号字符覆色: {:?}",
        s1[1].1
    );
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.test_clear_fold_brackets());
    });
    let (_, brev2) = cx.update(|_, cx| ed.read(cx).test_style_revs());
    assert_ne!(brev2, brev1, "清空括号表应推进括号样式修订");
    let s2 = snapshot(cx);
    assert!(
        s2[1].1.is_empty(),
        "括号表清空后不得残留旧括号覆色: {:?}",
        s2[1].1
    );

    // 编辑含括号文本 → 同步落地扫描（括号表重建 + 括号修订推进）→ 覆色恢复且重算合并。
    let off = cx.update(|_, cx| ed.read(cx).offset_for_line_col(1, 4));
    cx.update(|_, cx| {
        ed.update(cx, |ed, cp| {
            ed.set_caret_to(off);
            ed.insert_text("(", cp);
            assert!(ed.test_scan_sync_land(), "含括号编辑应同步落地增量扫描");
        });
    });
    let s3 = snapshot(cx);
    assert!(
        s3[1].1.iter().any(|(_, st)| st.color.is_some()),
        "扫描落地后括号字符覆色应恢复: {:?}",
        s3[1].1
    );
    let (_, _, merges2) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert!(
        merges2 > merges1,
        "括号修订推进后应重新执行括号覆色合并（merges {merges1} → {merges2}）"
    );
}

/// 语言切换与主题明暗切换推进样式修订并清样式存储：旧样式不得复用（颜色随输入变）。
#[gpui::test]
fn theme_dark_language_change_invalidates_style_line_store(cx: &mut TestAppContext) {
    let text = "fn main() {\n    let x: u32 = 1; // c\n}\n";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let snapshot = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
        })
    };
    let s_plain = snapshot(cx);
    let (_, conv_a, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    let s_rust = snapshot(cx);
    let (_, conv_b, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_ne!(s_rust, s_plain, "语言切换应更新行样式");
    assert!(
        conv_b > conv_a,
        "语言切换应清样式存储并重转（conversion {conv_a} → {conv_b}）"
    );
    let _ = snapshot(cx);
    let (_, conv_c, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_eq!(conv_c, conv_b, "语言稳定后连续帧不再转换");

    cx.update(|_, cx| {
        ui::theme::Theme::set(ui::theme::ThemeMode::Dark, cx);
    });
    settle(cx);
    let s_dark = snapshot(cx);
    let (_, conv_d, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_ne!(s_dark, s_rust, "明暗切换应改变高亮颜色（不得复用旧色板样式）");
    assert!(
        conv_d > conv_c,
        "明暗切换应使样式存储失效并重转（conversion {conv_c} → {conv_d}）"
    );
    cx.update(|_, cx| {
        ui::theme::Theme::set(ui::theme::ThemeMode::Light, cx);
    });
    settle(cx);
}

/// 行级修订身份：编辑一行只失效该行的 `RowCache`/`RowWidthCache` 条目，未受影响行
/// （Long 行宽索引与行静态内容）跨编辑继续命中（替代旧全局 version 整窗失效）。
#[gpui::test]
fn line_revision_preserves_unaffected_row_cache_and_width_cache_across_edit(
    cx: &mut TestAppContext,
) {
    let line_a = mixed_long_line(350);
    let line_b = mixed_long_line(360);
    let text = format!("{line_a}\n{line_b}\nplain");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 预热两行 Long 宽度索引（row_total_width 触发 RowWidthCache 建索引；浅 byte 列
    // 走有界直接扫描不建索引，故此处用总宽入口显式物化）。
    let builds0 = cx.update(|window, cx| {
        let ed = ed.read(cx);
        assert!(ed.test_row_total_width(window, 0).is_some());
        assert!(ed.test_row_total_width(window, 1).is_some());
        ed.test_row_width_cache_stats().0
    });
    assert!(builds0 >= 2, "两行 Long 应各建宽索引（builds={builds0}）");

    // 预热 RowCache（窗口 0..=2 三行）。
    cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            let _ = e.test_build_rows_snapshot(window, 0, 2);
        });
    });
    let hits0 = cx.update(|_, cx| ed.read(cx).test_row_cache().0);

    // 编辑第 0 行（同字节数、不换行）：仅 row0 行戳换新；row1/row2 行戳（及行号）保留。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.apply_replaces(&[(0..1, "Z".to_string())]);
        });
    });

    // 宽索引：受影响 row0 重建一次，未受影响 row1 命中复用（builds 只 +1）。
    let builds_after = cx.update(|window, cx| {
        let ed = ed.read(cx);
        assert!(ed.test_row_total_width(window, 0).is_some());
        assert!(ed.test_row_total_width(window, 1).is_some());
        ed.test_row_width_cache_stats().0
    });
    assert_eq!(
        builds_after,
        builds0 + 1,
        "仅编辑行重建宽索引，未编辑 Long 行应复用 RowWidthCache（{builds0} → {builds_after}）"
    );

    // RowCache：重建窗口 0..=2 → 未编辑 row1/row2 继续命中，仅 row0 重物化。
    let snap = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 0, 2))
    });
    let hits1 = cx.update(|_, cx| ed.read(cx).test_row_cache().0);
    assert!(
        hits1 - hits0 >= 2,
        "未编辑行 1/2 应继续命中 RowCache（hits {hits0} → {hits1}）"
    );
    assert!(snap[0].0.starts_with('Z'), "编辑行应反映新内容: {:?}", snap[0].0);
    assert_eq!(snap[1].0, line_b, "未编辑 Long 行文本应保持不变");
    assert_eq!(snap[2].0, "plain", "未编辑尾行文本应保持不变");
}

/// 方案2 护栏：`apply_live_replay` 的「先干跑自检后落盘」契约——基线一致时按序重放成功、
/// 产物 == 期望全文；基线错位（越界 / 切中多字节字符 / 终态不符，如 CRLF/BOM/漏 op 的
/// 偏移漂移）时**不改动缓冲区**、返回 `false`，由调用方（`app::commit_live`）回退行级
/// diff。若护栏失败也把缓冲区改掉，fallback 的 diff 基线就会取到污损文本，内容必错。
#[gpui::test]
fn live_replay_guard_never_mutates_on_drift(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        // 基线一致（happy path）：1 条 op 按序重放 → true 且内容 == 期望。
        ed.update(cx, |ed, _| {
            ed.set_text("a\nb\n");
            let ops = vec![(0..0, gpui::SharedString::from("+"))];
            assert!(ed.apply_live_replay(&ops, "+a\nb\n"), "基线一致时应重放成功");
            assert_eq!(ed.text_string(), "+a\nb\n", "重放后内容应等于期望全文");
        });
        // 终态错位：op 重放到本缓冲区的产物 != 期望（模拟外部漂移基线）→ 不改动、false。
        ed.update(cx, |ed, _| {
            ed.set_text("a\nb\n");
            let before = ed.text_string();
            let ops = vec![(0..0, gpui::SharedString::from("+"))];
            assert!(
                !ed.apply_live_replay(&ops, "+X\na\nb\n"),
                "终态不符时应判定漂移并拒绝"
            );
            assert_eq!(ed.text_string(), before, "护栏失败不得改动缓冲区");
        });
        // 越界错位：op 区间超出当前文档尾 → 不改动、false。
        ed.update(cx, |ed, _| {
            ed.set_text("a\nb\n");
            let before = ed.text_string();
            let ops = vec![(99..120, gpui::SharedString::from("x"))];
            assert!(
                !ed.apply_live_replay(&ops, "x"),
                "越界 op 应被护栏拒绝"
            );
            assert_eq!(ed.text_string(), before, "越界时不得改动缓冲区");
        });
        // 切中多字节字符：op 区间切破 UTF-8 字符边界 → 不改动、false。
        ed.update(cx, |ed, _| {
            ed.set_text("中文内容");
            let before = ed.text_string();
            let ops = vec![(1..2, gpui::SharedString::from("X"))];
            assert!(
                !ed.apply_live_replay(&ops, "X中文内容"),
                "切中字符边界的 op 应被护栏拒绝"
            );
            assert_eq!(ed.text_string(), before, "切中字符时不得改动缓冲区");
        });
    });
}

// ---------------------------------------------------------------------------
// Wave2-S1：折叠候选 / 括号配对后台**增量**刷新（受影响段局部重扫 + 尾部平移）
// ---------------------------------------------------------------------------

/// 对拍 oracle：对当前文本跑整篇扫描，返回按 `start` / `open_line` 排序的
/// fold 候选 / 括号配对（与视图落地口径一致）。
fn full_scan_oracle(text: &str) -> (Vec<Fold>, Vec<crate::editor::fold::BracketPair>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    let mut folds = crate::editor::fold::scan_fold_candidates(
        |i: usize| {
            lines
                .get(i)
                .map(|s| gpui::SharedString::from(*s))
                .unwrap_or_else(|| gpui::SharedString::new_static(""))
        },
        n,
    );
    folds.sort_by_key(|f| f.start);
    let mut pairs = crate::editor::fold::scan_bracket_pairs(
        |i: usize| {
            lines
                .get(i)
                .map(|s| gpui::SharedString::from(*s))
                .unwrap_or_else(|| gpui::SharedString::new_static(""))
        },
        n,
    );
    pairs.sort_by_key(|p| p.open_line);
    (folds, pairs)
}

/// 断言当前编辑器的 fold 候选 / 括号配对与整篇扫描逐位一致（对拍）。
fn assert_scan_parity(host: &Entity<Host>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        let cands = ed.test_fold_candidates().to_vec();
        let pairs = ed.test_bracket_pairs().to_vec();
        let text = ed.text_string();
        let (ef, ep) = full_scan_oracle(&text);
        assert_eq!(cands, ef, "折叠候选与整篇扫描不一致（text={text:?}）");
        assert_eq!(pairs, ep, "括号配对与整篇扫描不一致（text={text:?}）");
    });
}

/// 等待后台折叠候选/括号配对扫描落地：先强制渲染一帧让 render 把 `scan_dirty_edit`
/// 挂起的扫描真正 spawn，再用时钟推进 + 毫秒级 sleep 多泵几轮（测试执行器的后台
/// 线程需真实时间，`run_until_parked` 恒零时间不够），在途任务（`scan_inflight`）
/// 结束即返回；无在途任务直接返回。
#[gpui::test]
fn structural_edits_update_fold_brackets_incrementally(cx: &mut TestAppContext) {
    // 结构编辑/删除后：折叠候选与括号配对经**增量**刷新（受影响段局部重扫 + 尾部
    // 平移）落地，结果与整篇扫描逐位一致；且确实走增量路径（非 O(全文) 整篇兜底）。
    // 刷新用测试**同步**落地入口 `test_scan_sync_land`（与后台刷新共用同一计算函数
    // `compute_fold_brackets`；后台调度的异步链路另由 `async_refresh_lands_incrementally`
    // 冒烟覆盖）。注意：`test_scan_sync_land` 必须与编辑同一 `ed.update` 闭包内调用，
    // 否则测试执行器会在语句间自动渲染、先行消费 `scan_dirty_edit`。
    let text = "fn a() {\n    let x = {\n        y,\n    };\n    z();\n}\nfn b() {\n    w();\n}";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 打开时同步整篇扫描即对拍基准。
    assert_scan_parity(&host, cx);

    // 编辑 1：`z();` 行首插入换行 + 更深缩进的新 if 块（净 +2 行、新 brace）。
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            let off = ed.offset_for_line_col(4, 0);
            ed.set_caret_to(off);
            ed.insert_text("\n    if ok {\n        q();\n    }", cx);
            assert!(ed.test_scan_sync_land(), "结构插入应走增量路径");
        })
    });
    assert_scan_parity(&host, cx);

    // 编辑 2：删掉整个 if 块（多行删除，净 −3）——走真实编辑主链（apply_edit_synced）。
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            let (a, b) = (ed.offset_for_line_col(5, 0), ed.offset_for_line_col(8, 0));
            ed.apply_replaces(&[(a..b, String::new())]);
            assert!(ed.test_scan_sync_land(), "多行删除应走增量路径");
        })
    });
    assert_scan_parity(&host, cx);

    let (inc, full) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_scan_landings());
    assert!(
        inc >= 2 && full <= 1,
        "结构编辑应走增量路径而非整篇兜底（inc={inc} full={full}）"
    );
}

/// 泵空测试执行器里的后台异步任务（真实应用由 RAF/notify + OS 事件循环持续驱动；
/// 测试执行器对 render 内 `cx.spawn` 轮询不足 → 用时钟推进 + 毫秒级 sleep 兜底，
/// 与仓库其它异步模块（pdf/video/image）同款挠法）。
fn pump_async(cx: &mut VisualTestContext) {
    for _ in 0..40 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn undo_redo_keep_fold_brackets_parity_and_incremental(cx: &mut TestAppContext) {
    // undo/redo（文档行数变化路径）同样登记受影响行段：增量刷新落地后与整篇扫描
    // 一致；激活折叠在编辑后保持合理（FoldMap 平移/展开不越界）。
    let text = "fn a() {\n    let x = {\n        y,\n    };\n    z();\n}\nfn b() {\n    w();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let w = window_handle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 预置一个激活折叠 [1,5)（fn a 体）→ 编辑后折叠状态仍合理。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_set_fold(1, 5)));
    settle(cx);

    // 结构编辑：`z();` 行首插入换行 + 一行（同一闭包内同步增量落地）。
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            let off = ed.offset_for_line_col(4, 0);
            ed.set_caret_to(off);
            ed.insert_text("\n    q();", cx);
            assert!(ed.test_scan_sync_land(), "结构编辑应走增量路径");
        })
    });
    assert_scan_parity(&host, cx);
    // 编辑进折叠体 → 该折叠被展开（FoldMap.sync_edit），不得残留越界区间。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        for f in ed.test_folds().folds() {
            assert!(
                f.start < f.end && f.end <= ed.text_string().split('\n').count(),
                "折叠区间越界：{f:?}"
            );
        }
    });

    // 撤销（键盘路径 → render 起后台异步增量刷新）→ 对拍仍一致。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-z").unwrap());
    pump_async(cx);
    assert_scan_parity(&host, cx);

    // 重做 → 对拍仍一致。
    cx.dispatch_keystroke(w, Keystroke::parse("ctrl-y").unwrap());
    pump_async(cx);
    assert_scan_parity(&host, cx);

    let (inc, full) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_scan_landings());
    assert!(
        inc >= 3 && full <= 1,
        "编辑 + 撤销 + 重做都应走增量路径（inc={inc} full={full}）"
    );
}

/// 后台异步刷新链路冒烟：一次结构编辑后，`cx.spawn` + `background_executor` + 落地
/// 通知的全链路在真实渲染帧驱动下能增量落地（首帧即与整篇扫描一致）。测试执行器
/// 只可靠轮询**首个** render 内 spawn 的任务（后续轮的轮询属观测器材性，已由同步
/// 落地入口覆盖），真实应用由 OS 事件循环持续驱动、无此问题。
#[gpui::test]
fn async_refresh_lands_incrementally(cx: &mut TestAppContext) {
    let text = "fn a() {\n    let x = {\n        y,\n    };\n}\nfn b() {\n    w();\n}";
    let (host, cx) = open(cx, text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 结构编辑：`x();` 后插入换成 + 更深块。
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            let off = ed.offset_for_line_col(2, 0);
            ed.set_caret_to(off);
            ed.insert_text("\n        q();\n    }\n    r();\n}\nfn c() {", cx);
        })
    });
    settle(cx);
    // 渲染驱动下增量落地已就绪（对拍整篇扫描）且确实走了增量路径。
    assert_scan_parity(&host, cx);
    let (inc, full) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_scan_landings());
    assert!(inc >= 1, "异步后台刷新应走增量路径（inc={inc} full={full}）");
}

/// 同步落地（`test_scan_sync_land`）与后台异步刷新同一编辑 fixture 的输出逐位一致
/// （fold 候选 / 括号配对 / 括号字符；两条路径共用 `compute_fold_brackets*`）。
#[gpui::test]
fn sync_and_background_fold_bracket_scan_outputs_identical(cx: &mut TestAppContext) {
    let text = "fn a() {\n    let x = {\n        y,\n    };\n    z();\n}\nfn b() {\n    w();\n}";
    let edit_text = "\n        q();\n    }\n    r();\n}\nfn c() {";

    // 同步落地路径。
    let (host_sync, cx) = open(cx, text);
    let ed_sync = cx.update(|_, cx| host_sync.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed_sync.update(cx, |ed, cx| {
            let off = ed.offset_for_line_col(2, 0);
            ed.set_caret_to(off);
            ed.insert_text(edit_text, cx);
            assert!(ed.test_scan_sync_land(), "同步路径应增量落地");
        })
    });
    let sync_state = cx.update(|_, cx| {
        let ed = host_sync.read(cx).ed.read(cx);
        (
            ed.test_fold_candidates().to_vec(),
            ed.test_bracket_pairs().to_vec(),
            ed.test_bracket_chars().to_vec(),
        )
    });

    // 后台异步刷新路径（同一起始文本与同一编辑）。
    let (host_bg, cx) = open(cx, text);
    let ed_bg = cx.update(|_, cx| host_bg.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed_bg.update(cx, |ed, cx| {
            let off = ed.offset_for_line_col(2, 0);
            ed.set_caret_to(off);
            ed.insert_text(edit_text, cx);
        })
    });
    settle(cx);
    pump_async(cx);
    let bg_state = cx.update(|_, cx| {
        let ed = host_bg.read(cx).ed.read(cx);
        (
            ed.test_fold_candidates().to_vec(),
            ed.test_bracket_pairs().to_vec(),
            ed.test_bracket_chars().to_vec(),
        )
    });
    assert_eq!(
        sync_state, bg_state,
        "同步与后台刷新在既有 fixture 上的 fold/括号配对/括号字符应逐位一致"
    );
    let (inc, full) = cx.update(|_, cx| host_bg.read(cx).ed.read(cx).test_scan_landings());
    assert!(inc >= 1, "后台刷新应已增量落地（inc={inc} full={full}）");
}

/// Extreme 行（>16384B）在编辑器落地结果中：`bracket_char_depths` 无该行项、配对不跨
/// 屏障、光标落在屏障行无失效 active_pair（屏障后正常块仍关联）。
#[gpui::test]
fn extreme_line_editor_scan_no_invalid_chars_or_active_pair(cx: &mut TestAppContext) {
    let extreme = format!("    let s = \"{}\"; {{", "a".repeat(17_000));
    let text = format!(
        "fn a() {{\n    if x {{\n    }}\n{}\nfn b() {{\n    y();\n}}",
        extreme
    );
    let (host, cx) = open(cx, &text);
    let (pairs, chars) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (
            ed.test_bracket_pairs().to_vec(),
            ed.test_bracket_chars().to_vec(),
        )
    });
    assert!(
        chars.iter().all(|c| c.line != 3),
        "Extreme 行不得有括号字符表项（帧内覆色跳过该行）: {:?}",
        chars.iter().filter(|c| c.line == 3).collect::<Vec<_>>()
    );
    let got: Vec<(usize, usize)> = pairs
        .iter()
        .map(|p| (p.open_line, p.close_line))
        .collect();
    assert_eq!(
        got,
        vec![(1, 2), (4, 6)],
        "屏障前 (1,2)/屏障后 (4,6) 正常，跨屏障 fn a 开口作废"
    );
    assert!(
        pairs
            .iter()
            .all(|p| !(p.open_line <= 3 && p.close_line > 3)),
        "不得有跨 Extreme 屏障的配对"
    );

    // 光标落在 Extreme 屏障行：无跨屏障/残留 active_pair。
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let off_extreme = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(3, 0));
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_caret_to(off_extreme)));
    let ap_extreme = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_pair());
    assert!(
        ap_extreme.is_none(),
        "Extreme 屏障行不应关联任何括对: {ap_extreme:?}"
    );
    // 屏障后正常块内的行仍关联到有效括对 (4,6)。
    let off_after = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(5, 0));
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_caret_to(off_after)));
    let ap_after = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_pair());
    assert_eq!(
        ap_after.map(|p| (p.open_line, p.close_line)),
        Some((4, 6)),
        "屏障后普通块应正常关联 active_pair"
    );
}




#[gpui::test]
fn quick_scroll_progressive_fill_reaches_full_color(cx: &mut TestAppContext) {
    // 分片补色回归：大 `.rs` 远跳（>160 行缺口）后，延后帧不再整窗空样式，而是从
    // **可见区顶部**起每帧补 `HL_FILL_BUDGET_ROWS` 行真颜色。两段验证：
    // A) 确定性补色状态机（`test_fill_step` 直接驱动步进，不经渲染帧）：①首步后
    //    可见区顶部若干行已入缓存（非空颜色）、窗口底未补（不是全窗重锚，告别全空）；
    //    ②同窗口下一步有色前缀变长；③多步补满 → 整窗有色（done）→ 下帧命中缓存；
    //    ④窗口变（仍在拖）→ 重锚回新可见顶、顶部带重新有色。
    // B) 真实渲染集成（`build_rows` 经 draw 跑；延后帧 `request_animation_frame` 预约
    //    下一帧、flush 驱动到静止）：远跳后最终满窗有色（告别 1s 死白），fill 会话
    //    复位（自动静止、无空转帧）。
    let text: String = (0..120_000)
        .map(|i| match i % 4 {
            0 => format!("fn foo{i}() {{ // c{i}\n"),
            1 => format!("let x: u32 = {i} + 1;\n"),
            2 => format!("core::writeln!(\"fmt {i}\");\n"),
            _ => format!("struct S{i} {{ a: u32, }}\n"),
        })
        .collect();
    let (host, cx) = open(cx, &text);
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let row_runs = |ed: &Entity<CodeEditor>, cx: &mut VisualTestContext, logical: usize| {
        cx.update(|_, cx| ed.read(cx).test_hl_row_runs(logical))
    };
    let fill_step = |ed: &Entity<CodeEditor>, cx: &mut VisualTestContext,
                     lo_l: usize,
                     hi_l: usize,
                     vis_top_l: usize| {
        cx.update(|_, cx| {
            ed.update(cx, |ed, _| ed.test_fill_step(lo_l, hi_l, vis_top_l))
        })
    };

    // A1) 首步（远窗口 [71900, 72060]，可见顶 71960）：只补可见区顶部一截（BUDGET 行），
    //     顶部已有非空颜色、窗口底未补（不是全窗重锚）。
    let (range1, done1) = fill_step(&ed, cx, 71_900, 72_060, 71_960);
    assert_eq!(range1.0, 71_960, "补色起点=可见区顶部 vis_top（非窗口 lo）");
    // 恢复预算：HL_FILL_BUDGET_ROWS=32 / HL_FILL_BUDGET_BYTES=64KiB → 首步补 32 行前缀
    // （短行 ~30B/行，字节远未触顶；回看 16 行另计但总字节仍 ≪64KiB）。
    assert_eq!(range1.1, 71_960 + 31, "首步恰好补 32 行 BUDGET 前缀");
    assert!(!done1, "首步未整窗覆盖（分片推进中）");
    assert!(
        (0..32).all(|k| row_runs(&ed, cx, 71_960 + k) > 0),
        "首步后可见区顶部 32 行应已有非空颜色（不是全空）"
    );
    assert!(
        row_runs(&ed, cx, 72_052) == 0,
        "同帧窗口底仍未补（分片：本帧只补可见区顶部前缀）"
    );

    // A2) 同窗口下一步：有色前缀变长（游标继续下推）。
    let (range2, done2) = fill_step(&ed, cx, 71_900, 72_060, 71_960);
    assert_eq!(range2.1, 71_960 + 63, "同窗口下一帧应再补 32 行到 64 行前缀");
    assert!(
        (0..64).all(|k| row_runs(&ed, cx, 71_960 + k) > 0),
        "第二次步进后 64 行前缀内全部有色（含上一帧的部分）"
    );
    assert!(!done2, "两步后仍未整窗覆盖");

    // A3) 继续步进到补满：整窗有色（done=true，缓存覆盖整个请求窗 → 下帧命中快路径）。
    let mut done_fill = done2;
    // 32 行/帧 → 101 行可见区再 2 步补完；上限 8 步留余量。
    for _ in 0..8 {
        if done_fill {
            break;
        }
        let (_, d) = fill_step(&ed, cx, 71_900, 72_060, 71_960);
        done_fill = d;
    }
    assert!(done_fill, "多步后应整窗覆盖（done）");
    assert!(
        (72_000..72_060).all(|k| row_runs(&ed, cx, k) > 0),
        "多步补满后窗口深部也应有色（非只顶部前缀）"
    );
    let (_r5, done5) = fill_step(&ed, cx, 71_900, 72_060, 71_960);
    assert!(done5, "补满后保持 done（无空转）");
    let (_r6, done6) = fill_step(&ed, cx, 71_900, 72_060, 71_960);
    assert!(done6, "补满后反复步进保持 done（不重锚、不空转）");
    assert!(
        (72_000..72_060).all(|k| row_runs(&ed, cx, k) > 0),
        "补满后整窗保持有色（后续帧缓存命中）"
    );

    // A4) 窗口变了（仍在拖）：重锚回新可见顶，顶部带重新有色、新窗口深部未补。
    let (range7, done7) = fill_step(&ed, cx, 72_040, 73_200, 72_100);
    assert_eq!(range7.0, 72_100, "拖走后重锚回新可见顶");
    assert!(!done7, "新窗口步进中仍未覆盖全窗");
    assert!(
        (0..32).all(|k| row_runs(&ed, cx, 72_100 + k) > 0),
        "拖走后新窗口顶部 32 行也应立即有色带"
    );
    assert!(
        row_runs(&ed, cx, 73_192) == 0,
        "新窗口底部未补（拖动中仍在推进）"
    );

    // B) 真实渲染集成：远跳新窗口并 flush 到静止 → 语义同 A，走真实 draw 路径
    //    （含延后帧里 `request_animation_frame` 的下一帧回调），最终满窗有色且会话复位。
    cx.update(|_, cx| {
        let ed2 = host.read(cx).ed.clone();
        ed2.update(cx, |ed, _| ed.test_scroll_to_px(73_960.0 * lh));
    });
    // 恢复预算 32 行/帧 → 80 行深部需 3 帧；给 10 帧上限（仍远快于单帧整窗重锚）。
    for _ in 0..10 {
        let _ = cx.refresh();
        cx.update(|_, _| {});
    }
    assert!(
        row_runs(&ed, cx, 73_960) > 0 && row_runs(&ed, cx, 74_040) > 0,
        "真实渲染远跳后可见顶与更深行都应有色（告别死白）"
    );
    cx.update(|_, cx| {
        let ed2 = host.read(cx).ed.clone();
        ed2.update(cx, |ed, _| ed.test_scroll_to_px(74_000.0 * lh));
    });
    for _ in 0..10 {
        let _ = cx.refresh();
        cx.update(|_, _| {});
    }
    assert_eq!(
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_hl_fill()),
        Some(((0, 0), 0, 0)),
        "渲染静止后分片会话应复位（自动静止、无空转帧）"
    );
    assert!(
        row_runs(&ed, cx, 74_000) > 0 && row_runs(&ed, cx, 74_080) > 0,
        "再次远跳静止后新窗口整窗有色（告别死白）"
    );
}

// ---------------------------------------------------------------------------
// 拖动滚动条高亮慢半拍：停稳后继续滚动首帧可见行不得整片空样式
// ---------------------------------------------------------------------------

/// 真实 render 请求窗口的典型可见行数（`ceil(view_h / lh)`；headless 800px / 20px）。
const DRAG_NROWS: usize = 40;

type RowSnapshot = Vec<(String, Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>)>;

fn rust_large_doc_text() -> String {
    (0..120_000)
        .map(|i| match i % 4 {
            0 => format!("fn foo{i}() {{ // c{i}\n"),
            1 => format!("let x: u32 = {i} + 1;\n"),
            2 => format!("core::writeln!(\"fmt {i}\");\n"),
            _ => format!("struct S{i} {{ a: u32, }}\n"),
        })
        .collect()
}

/// 走真实 `build_rows` 窗口路径（同 `render.rs` 的 `[vis_top-nrows, vis_top+2*nrows]`）。
fn drag_frame(
    ed: &Entity<CodeEditor>,
    cx: &mut VisualTestContext,
    lo: usize,
    hi: usize,
    vis_top: usize,
) -> RowSnapshot {
    cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, lo, hi, vis_top)
        })
    })
}

fn assert_visible_rows_colored(
    rows: &RowSnapshot,
    lo: usize,
    vis_top: usize,
    nrows: usize,
    label: &str,
) {
    let start = vis_top.saturating_sub(lo);
    let end = (start + nrows).min(rows.len());
    let blank: Vec<usize> = (start..end)
        .filter(|&i| rows[i].1.is_empty())
        .map(|i| lo + i)
        .collect();
    assert!(
        blank.is_empty(),
        "{label}: 可见行 [{vis_top}, {}] 有 {}/{} 行空样式占位（前若干={:?}，请求窗=[{lo}, {}]，返回 {} 行）",
        vis_top + nrows - 1,
        blank.len(),
        end - start,
        &blank[..blank.len().min(8)],
        lo + rows.len().saturating_sub(1),
        rows.len(),
    );
}

/// 断言逻辑行区间 `[first, first+count)` 在返回快照中均有真颜色（非空样式占位）。
fn assert_rows_colored(
    rows: &RowSnapshot,
    lo: usize,
    first: usize,
    count: usize,
    label: &str,
) {
    let start = first.saturating_sub(lo);
    let end = (start + count).min(rows.len());
    let blank: Vec<usize> = (start..end)
        .filter(|&i| rows[i].1.is_empty())
        .map(|i| lo + i)
        .collect();
    assert!(
        blank.is_empty(),
        "{label}: 行区间 [{first}, {}] 有 {}/{} 行空样式占位（前若干={:?}，请求窗 lo={lo}，返回 {} 行）",
        first + count - 1,
        blank.len(),
        end - start,
        &blank[..blank.len().min(8)],
        rows.len(),
    );
}

/// 以真实请求窗驱动 fill 到稳定态（`test_invalidate_highlighter` 后反复 `build_rows`，
/// 帧外直调无 RAF，与现有分片补色测试同姿势）；返回请求窗 `(lo, hi)`。
fn run_stable_fill_window(
    ed: &Entity<CodeEditor>,
    cx: &mut VisualTestContext,
    vis_top: usize,
    nrows: usize,
) -> (usize, usize) {
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    let lo = vis_top.saturating_sub(nrows);
    let hi = vis_top + nrows * 2;
    let mut last = Vec::new();
    for _ in 0..32 {
        last = drag_frame(ed, cx, lo, hi, vis_top);
    }
    assert_visible_rows_colored(&last, lo, vis_top, nrows, "初始稳定 fill");
    (lo, hi)
}

#[gpui::test]
fn scroll_down_one_row_after_stable_fill_keeps_visible_rows_colored(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let (lo, hi) = run_stable_fill_window(&ed, cx, vis_top, nrows);

    // 先停稳后向下拖 1 行：请求窗整体下移一行。旧缓存已覆盖整个新可见区，
    // 单帧渲染就应全部有真颜色，不得退回「只补顶部一截（32 行预算）、其余可见行 None」。
    let new_vis = vis_top + 1;
    let rows = drag_frame(&ed, cx, lo + 1, hi + 1, new_vis);
    assert_visible_rows_colored(&rows, lo + 1, new_vis, nrows, "停稳后向下拖 D=1 首帧");
}

#[gpui::test]
fn scroll_down_forty_rows_keeps_visible_rows_colored_same_frame(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let (lo, hi) = run_stable_fill_window(&ed, cx, vis_top, nrows);

    // 停稳后向下拖一屏（D=40）：底部缺口 40 ≤ 恢复后的 EXTEND 160 预算 →
    // `accept_deferred_with_visible` 走 Quick 单帧同步 extend（非 fill 重置游标路径），
    // 该帧整窗可见行应立即着色；判别式：若退回收紧后的 16 行 EXTEND 预算则转 fill，
    // 首帧只输出顶部 32 行前缀 → 红。
    let new_vis = vis_top + 40;
    let rows = drag_frame(&ed, cx, lo + 40, hi + 40, new_vis);
    assert_visible_rows_colored(&rows, lo + 40, new_vis, nrows, "停稳后向下拖 D=40 首帧");
}

#[gpui::test]
fn consecutive_drag_frames_do_not_blank_visible_rows(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let _ = run_stable_fill_window(&ed, cx, vis_top, nrows);

    // 模拟滚动条连续拖动：每帧窗口下移一屏（D=40）。每帧当前可见行都应有真颜色
    // （新进入行属于同步 extend 预算内），不得在拖动期间整片空样式。
    for k in 1..=6 {
        let vis = vis_top + k * 40;
        let lo = vis.saturating_sub(nrows);
        let hi = vis + nrows * 2;
        let rows = drag_frame(&ed, cx, lo, hi, vis);
        assert_visible_rows_colored(
            &rows,
            lo,
            vis,
            nrows,
            &format!("连续拖动第 {k} 帧 (vis_top={vis})"),
        );
    }
}

#[gpui::test]
fn fill_preserves_already_cached_visible_rows(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let lo = vis_top - nrows;
    let hi = vis_top + nrows * 2;
    // 预置缓存正好覆盖完整可见区 [vis_top, vis_top+nrows-1]（不含请求窗底部过扫）：
    // 请求窗底部缺口 hi−cached_end = 41 ≤ 恢复后的 EXTEND 160 预算 → 实际走 Quick
    // 同步 extend（非 Deferred/fill），锁 Quick 路径保留已缓存可见行不丢失。
    // 真正 Deferred/fill 路径的缓存保留由
    // `fill_deferred_preserves_cached_visible_rows_when_bottom_gap_beyond_extend_budget`
    // （底部缺口 201 > 160）覆盖。
    let cached_end = vis_top + nrows - 1;
    assert!(
        hi - cached_end <= 160,
        "夹具前提：底部缺口 {} 行 ≤ EXTEND 160 行，走 Quick 同步扩展",
        hi - cached_end
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_warm_highlight_rows(lo, cached_end))
    });

    let rows = drag_frame(&ed, cx, lo, hi, vis_top);
    assert_visible_rows_colored(
        &rows,
        lo,
        vis_top,
        nrows,
        "Quick 扩展首帧（可见行已缓存，不丢）",
    );
}

/// 恢复预算不变量：稳定 fill 后锚点应覆盖请求窗 lo 侧过扫（settle/top-fill 对齐到
/// `lo - lookback` 附近）、不残留 pending；同窗口下一帧纯命中（零 parse）且可见行全有色。
/// 判别式：撤掉 settle/锚点前插（锚点仍 > lo 或 pending 残留）→ base/parse 断言红。
#[gpui::test]
fn stable_fill_window_covers_request_window_and_next_frame_is_pure_hit(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let (lo, hi) = run_stable_fill_window(&ed, cx, vis_top, nrows);
    let base = cx.update(|_, cx| ed.read(cx).test_highlighter_base());
    assert!(
        base <= lo,
        "稳定 fill 后锚点应 ≤ 请求窗 lo（覆盖 lo 侧过扫；期望 lo−16={} 附近，实际 base={base}）",
        lo.saturating_sub(16)
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_pending()),
        None,
        "稳定 fill 后不得残留 pending"
    );

    let parse0 = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
    let rows = drag_frame(&ed, cx, lo, hi, vis_top);
    let parse1 = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
    assert_eq!(
        parse1 - parse0,
        0,
        "同窗口稳定后下一帧应纯命中缓存（零 parse，{parse0}→{parse1}）"
    );
    assert_visible_rows_colored(&rows, lo, vis_top, nrows, "稳定后同窗口纯命中");
}

/// 分片补色（Deferred）首帧必须保留已缓存可见行：请求窗 `[vis−200, vis+400]` 底部
/// 缺口 201 > EXTEND 预算 160 → 走 fill；预热缓存 `[lo, vis+199]` 覆盖整个可见区但
/// 不含底部过扫。首帧应经 `valid_coverage_end` 预推进游标并把已缓存可见行一并输出
/// （全部有色）。判别式：撤掉已缓存可见前缀预推进/输出 → 首帧只覆盖顶部 32 行、
/// 可见行 32+ 空样式红。
#[gpui::test]
fn fill_deferred_preserves_cached_visible_rows_when_bottom_gap_beyond_extend_budget(
    cx: &mut TestAppContext,
) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = 200usize;
    let vis_top = 5_000usize;
    let lo = vis_top - nrows;
    let hi = vis_top + nrows * 2;
    let cached_end = vis_top + nrows - 1;
    assert!(
        hi - cached_end > 160,
        "夹具前提：底部缺口 {} 行 > EXTEND 预算 160 行，走 Deferred/fill",
        hi - cached_end
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_warm_highlight_rows(lo, cached_end))
    });

    let rows = drag_frame(&ed, cx, lo, hi, vis_top);
    assert_visible_rows_colored(
        &rows,
        lo,
        vis_top,
        nrows,
        "Deferred fill 首帧（可见 200 行已缓存前缀）",
    );
}

/// 评审回归（远跳不桥接 extend）：稳定 fill 后缓存尾≈vis+80=5080；远跳 D=200 到
/// `new_vis=5200`、窗口 `[5160,5280]`。旧缺陷下首帧 fill 以旧缓存尾为起点
/// `extend_down` 5081..=5231（151 行，含永不出屏的桥接行）；修复后 `valid_coverage_end`
/// 判旧缓存不覆盖可见顶 → 游标重置回 5200 + 有界重锚 `5184..=5231` 仅 48 行、reparse 1。
/// 判别式：撤掉 reset/reanchor_window_with_revs → 首帧 parse 增量 >100 红。
#[gpui::test]
fn far_jump_fill_reanchors_within_fill_budget_no_bridge_extend(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let _ = run_stable_fill_window(&ed, cx, vis_top, nrows);

    let new_vis = vis_top + 200;
    let new_lo = new_vis - nrows;
    let new_hi = new_vis + nrows * 2;
    assert_eq!((new_lo, new_hi), (5160, 5280), "远跳窗口几何固定");
    let (parse0, rep0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_parse_count(),
            e.test_highlighter_reparse_count(),
        )
    });
    let rows1 = drag_frame(&ed, cx, new_lo, new_hi, new_vis);
    let (parse1, rep1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_parse_count(),
            e.test_highlighter_reparse_count(),
        )
    });
    let first_parse = parse1 - parse0;
    assert!(
        first_parse > 0 && first_parse <= 16 + 32,
        "远跳首帧应走有界重锚（lookback16 + 32 行预算 ≤48；旧缺陷桥接 extend 151 行），实际 {first_parse}"
    );
    assert_eq!(
        rep1 - rep0,
        1,
        "旧缓存不覆盖远跳可见顶 → 有界重锚 full_reparse 恰 1 次"
    );
    assert_rows_colored(&rows1, new_lo, new_vis, 32, "远跳首帧可见顶部 32 行");

    // 同窗口第二帧：缓存前缀命中，仅按 32 行/帧继续 extend；可见 40 行全部有色。
    let rows2 = drag_frame(&ed, cx, new_lo, new_hi, new_vis);
    let (parse2, rep2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_parse_count(),
            e.test_highlighter_reparse_count(),
        )
    });
    let second_parse = parse2 - parse1;
    assert!(
        second_parse <= 32,
        "同窗口第二帧只按 32 行/帧预算推进（实际 {second_parse}）"
    );
    assert_eq!(rep2, rep1, "同窗口后续帧不得重复 full_reparse");
    assert_visible_rows_colored(&rows2, new_lo, new_vis, nrows, "远跳第二帧可见 40 行");

    // 收尾（再 1~2 帧）：顶部/底部可见最终全有色；不得每帧重复 full_reparse
    // （收尾首帧顶部过扫有界补齐若上下文失配，至多一次有界重锚；次帧必须零重解析）。
    let mut rep_prev = rep1;
    for k in 3..=4 {
        let rows = drag_frame(&ed, cx, new_lo, new_hi, new_vis);
        let rep = cx.update(|_, cx| ed.read(cx).test_highlighter_reparse_count());
        let d = rep - rep_prev;
        if k == 3 {
            assert!(
                d <= 1,
                "收尾首帧 top-fill 前缀上下文失配至多一次有界重锚（增量 +{d}）"
            );
        } else {
            assert_eq!(d, 0, "重锚收口后收尾帧不得再 full_reparse（frame {k}）");
        }
        rep_prev = rep;
        assert_rows_colored(
            &rows,
            new_lo,
            new_vis,
            1,
            &format!("远跳收尾帧 {k} 顶部可见行"),
        );
        assert_rows_colored(
            &rows,
            new_lo,
            new_vis + nrows - 1,
            1,
            &format!("远跳收尾帧 {k} 底部可见行"),
        );
        assert_visible_rows_colored(
            &rows,
            new_lo,
            new_vis,
            nrows,
            &format!("远跳收尾帧 {k} 可见 40 行"),
        );
    }
}

/// 评审回归（fill 中切语言 stale cursor 重置）：预置缓存覆盖 `[lo, vis+199]` 后推进
/// 一帧 fill（游标 ~5232、fill 进行中），随后切语言 → highlighter 缓存失效
/// （`force_full`）但 `hl_fill` 保留旧 cursor。修复后同窗口下一帧经
/// `valid_coverage_end=None` 重置游标回可见顶并走 `reanchor_window_with_revs`
/// 有界重锚（只解析 lookback16+32=48 行、base=vis−16）；未修时旧 cursor 残留让
/// `highlight_window_with_revs(5000, ~5263)` 整段前缀 `full_reparse` ~280 行 → 红。
/// 判别式：撤掉 fill 路径 cursor 重置（或改回 `highlight_window_with_revs`）→ parse 增量红。
#[gpui::test]
fn language_switch_mid_fill_resets_cursor_and_bounds_parse(cx: &mut TestAppContext) {
    let text: String = (0..120_000)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = 200usize;
    let vis_top = 5_000usize;
    let lo = vis_top - nrows;
    let hi = vis_top + nrows * 2;
    let cached_end = vis_top + nrows - 1;
    assert!(
        hi - cached_end > 160,
        "夹具前提：底部缺口 {} 行 > EXTEND 160，走 Deferred/fill",
        hi - cached_end
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_warm_highlight_rows(lo, cached_end))
    });

    // 一帧 fill：缓存前缀 [lo, cached_end] 预推进游标 → 再补 32 行到 ~5232。
    let _ = drag_frame(&ed, cx, lo, hi, vis_top);
    let (win, fill_vis, cursor) = cx
        .update(|_, cx| ed.read(cx).test_hl_fill())
        .expect("test_hl_fill 应返回当前分片会话");
    assert_eq!(win, (lo, hi), "fill 会话窗口应登记为当前请求窗");
    assert_eq!(fill_vis, vis_top, "fill 起点应为可见区顶部");
    assert!(
        cursor > cached_end,
        "fill 应已越过预置缓存前缀并处于进行中（cursor={cursor}, cached_end={cached_end}）"
    );

    let (parse0, rep0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_parse_count(),
            e.test_highlighter_reparse_count(),
        )
    });
    // 中途中切语言：highlighter 缓存/快照清空 + force_full，但不清 `hl_fill`。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("python")));
    });
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_fill()).map(|f| f.2),
        Some(cursor),
        "语言切换不得清 hl_fill（夹具前提：旧 cursor 仍在）"
    );

    let rows_switched = drag_frame(&ed, cx, lo, hi, vis_top);
    let (parse1, rep1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_parse_count(),
            e.test_highlighter_reparse_count(),
        )
    });
    let switched_parse = parse1 - parse0;
    assert!(
        switched_parse > 0 && switched_parse <= 16 + 32,
        "切语言后同窗口 fill 应重置游标并有界重锚（lookback16+32=48 行；旧 cursor 残留会整段前缀 full_reparse ~280 行），实际 {switched_parse}"
    );
    assert_eq!(
        rep1 - rep0,
        1,
        "陈旧缓存迫使有界重锚 full_reparse 恰 1 次"
    );
    let base = cx.update(|_, cx| ed.read(cx).test_highlighter_base());
    assert!(
        base <= vis_top,
        "重锚锚点应对齐可见顶（期望 vis−16={}，实际 base={base}）",
        vis_top - 16
    );
    assert_rows_colored(&rows_switched, lo, vis_top, 32, "切语言后首帧可见顶部 32 行");

    // 后续帧按 32 行推进直到可见 200 行全部有色；不得反复 full_reparse。
    let mut rows = rows_switched;
    let mut prev_parse = parse1;
    let mut prev_rep = rep1;
    let mut all_colored = false;
    let start = vis_top - lo;
    for frame in 1..=8 {
        rows = drag_frame(&ed, cx, lo, hi, vis_top);
        let (parse_n, rep_n) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_parse_count(),
                e.test_highlighter_reparse_count(),
            )
        });
        let step_parse = parse_n - prev_parse;
        assert!(
            step_parse <= 32,
            "切语言后续帧 {frame} 只按 32 行/帧预算推进（实际 {step_parse}）"
        );
        assert_eq!(rep_n, prev_rep, "续帧 {frame} 不得反复 full_reparse");
        prev_parse = parse_n;
        prev_rep = rep_n;
        all_colored = (start..start + nrows).all(|i| !rows[i].1.is_empty());
        if all_colored {
            break;
        }
    }
    assert!(all_colored, "后续帧按 32 行推进后可见 200 行应全部有色");
    assert_visible_rows_colored(&rows, lo, vis_top, nrows, "切语言后 fill 收敛可见 200 行");
}

/// 真实几何上滚 D=40：稳定 fill 后上移整屏（`new_lo=lo−40, new_vis=vis−40`）。首帧
/// Partial（可见区已覆盖、顶部过扫留空）；同窗口下一帧 top-fill 前缀（回看 16 + 缺口 24
/// + 边界 1 = 41 行 ≤ 前缀预算 256 行/64KiB）应成功前插并对齐锚点到 `new_lo − lookback`，
/// 可见行全有色。判别式：退回旧 prefix 32 行预算会 BudgetDenied（base 保持 > new_lo）红。
#[gpui::test]
fn upscroll_real_window_top_fill_prefix_succeeds_and_aligns_base(cx: &mut TestAppContext) {
    let text = rust_large_doc_text();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    let nrows = DRAG_NROWS;
    let vis_top = 5_000usize;
    let (lo, hi) = run_stable_fill_window(&ed, cx, vis_top, nrows);
    let version = cx.update(|_, cx| ed.read(cx).test_buffer_version());
    let d = 40usize;
    let new_lo = lo - d;
    let new_hi = hi - d;
    let new_vis = vis_top - d;

    let parse0 = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
    let rows1 = drag_frame(&ed, cx, new_lo, new_hi, new_vis);
    let parse1 = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
    assert_eq!(
        parse1, parse0,
        "上滚首帧应走 Partial 纯缓存渲染（零 parse，{parse0}→{parse1}）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
        Some((new_lo, new_hi, version)),
        "上滚首帧应登记顶部过扫补齐"
    );
    assert_visible_rows_colored(&rows1, new_lo, new_vis, nrows, "上滚首帧 Partial");

    let rows2 = drag_frame(&ed, cx, new_lo, new_hi, new_vis);
    let base = cx.update(|_, cx| ed.read(cx).test_highlighter_base());
    assert!(
        base <= new_lo,
        "top-fill 前缀成功后锚点应 ≤ new_lo（期望 new_lo−16={} 附近，实际 base={base}）",
        new_lo.saturating_sub(16)
    );
    assert_visible_rows_colored(&rows2, new_lo, new_vis, nrows, "上滚第二帧 top-fill 对齐");
}

// ---------------------------------------------------------------------------
// 超长行横向窗口化（见 `view::render::styled_row_text` / `long_line_window`）
// ---------------------------------------------------------------------------

#[gpui::test]
fn long_line_windows_to_visible_span(cx: &mut TestAppContext) {
    // 效果证据（真实渲染路径，`test_row_window_slice` 走生产同一 `long_line_window`）：
    // 200k 单行走窗口化后产出的文本长度 ≈ 可视窗口（远小于整行 200k），且随横滚
    // 左偏移跟随 hscroll（窗口更新不依赖新增缓存层，横滚即重绘）。
    let text = "x".repeat(200_000);
    let (host, cx) = open(cx, &text);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _, _) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let visible = cx.update(|_, cx| ed.read(cx).test_visible_chars());

    // 未横滚：窗口从行首起、文本长 ≈ 可视窗（+过扫余量），远小于整行 200k。
    let w0 = cx
        .update(|window, cx| ed.read(cx).test_row_window_slice(window, 0))
        .expect("200k 行应触发窗口化");
    let len0 = w0.0.end - w0.0.start;
    assert_eq!(w0.0.start, 0, "未横滚时窗口应始于行首");
    assert_eq!(w0.1, 0., "未横滚时左偏移应为 0");
    assert!(
        (20..2000).contains(&len0),
        "窗口文本应 ≈ 可视窗且 ≪ 200k（len={len0}，可视≈{visible}）"
    );
    assert!(
        len0 as f32 >= (visible as f32) * 0.5,
        "窗口至少覆盖大半可视窗（len={len0} visible={visible}）"
    );

    // 横向滚 ~5000px → 窗口跟随，左偏移 ≈ 已滚像素（±可视窗/格），文本仍 ≈ 可视窗。
    let ed_b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + 50.),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(5_000.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 1000., "应已横向滚动（hscroll={hscroll}）");
    let w1 = cx
        .update(|window, cx| ed.read(cx).test_row_window_slice(window, 0))
        .expect("横滚后仍应窗口化");
    let len1 = w1.0.end - w1.0.start;
    assert!(
        (20..2000).contains(&len1),
        "横滚后窗口仍 ≈ 可视窗、≪ 行（len={len1}）"
    );
    assert!(w1.0.start > 0, "横滚后窗口应整体右移（start={}", w1.0.start);
    assert!(
        (w1.1 - hscroll).abs() <= (visible as f32) * cw,
        "窗口左偏移应跟随 hscroll（offset={:.0} hscroll={hscroll:.0} 可视px≈{:.0}）",
        w1.1,
        (visible as f32) * cw
    );
}

#[gpui::test]
fn long_line_cjk_window_offset_matches_real_layout(cx: &mut TestAppContext) {
    // 行为等价守卫：CJK 全角字真实字形宽 ≠ 2×格宽（Consolas 回退字形），窗口化若按
    // 「格宽×列」估算左偏移会在深滚时产生累积漂移、光标与文字错位。断言窗口偏移与
    // 整行真实整形宽（`row_layout` x_for_index，光标/命中同一口径）一致 → 裁剪文本
    // 与光标坐标严格对齐；窗口字节区间两端落在字符边界（不劈开 UTF-8）。
    let cjk = "一".repeat(4000); // 4000 全角 = 8000 单位 = 12000 字节（远超可视窗）
    let (host, cx) = open(cx, &cjk);
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 滚到行中部（非量程尾，避免「整行已在可视窗内 → 回落整行」的退化分支）。
    let ed_b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 200.),
        px(ed_b.origin.y.as_f32() + 50.),
    );
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: pos,
        delta: gpui::ScrollDelta::Pixels(point(px(2_000.), px(0.))),
        modifiers: Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 500., "应已滚入行内（hscroll={hscroll}）");
    let w = cx
        .update(|window, cx| ed.read(cx).test_row_window_slice(window, 0))
        .expect("中部滚动应触发窗口化");
    assert!(w.0.start > 0, "窗口应始于行内（start={}", w.0.start);
    let real_start_x = cx
        .update(|window, cx| ed.read(cx).test_char_boundary_x(window, 0, w.0.start));
    assert!(
        (w.1 - real_start_x).abs() < 0.6,
        "窗口左偏移应与整行真实整形宽一致（offset={:.2} real={real_start_x:.2}）",
        w.1
    );
    // 裁剪两端均在字符边界（不劈开 CJK）→ 窗口末字节也应在边界上。
    let line = cx.update(|_, cx| host.read(cx).ed.read(cx).text_string());
    assert!(line.is_char_boundary(w.0.start) && line.is_char_boundary(w.0.end));
}

    /// 轨 B 基准（ignored）：点击 / 拖选 → paint 末尾「落帧」墙钟分布（min/median/p95）。
    /// 事件路径 = 生产 `CodeEditor::on_mouse_down/on_mouse_move`（含本轨新增 WY_TRACE
    /// `op_start("ed_click"/"ed_drag")`），本帧编辑器 paint 末尾 `op_finish_after_paint`
    /// 同帧结算——每轮计时「模拟事件 → run_until_parked + refresh（真实 paint）→ 落定」。
    /// 可选项：设 `BENCH_WY_TRACE_OUT=<path>` 时另端到端验证探针在 paint 末尾产出
    /// `OP kind=ed_click status=done` 行（WY_TRACE 同框架、真机同数据路径）。
    /// 运行：`cargo test -p editor bench_click_to_paint_frame_wall -- --ignored --nocapture`
    #[gpui::test]
    #[ignore]
    async fn bench_click_to_paint_frame_wall(cx: &mut TestAppContext) {
        use std::time::Instant;
        let text: String = (0..120)
            .map(|i| format!("line{i} some code content"))
            .collect::<Vec<_>>()
            .join("\n");
        let (host, cx) = open(cx, &text);
        focus(&host, cx);
        let lh = cx
            .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
            .max(1.);
        // 预热：编辑区首帧布局
        for _ in 0..3 {
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.run_until_parked();
        }
        let mods = Modifiers::default();
        const N: usize = 30;
        let mut clicks: Vec<f64> = Vec::with_capacity(N);
        for i in 0..N {
            // 点击点：x 避开 gutter，y 循环各行（点击即放置光标 → 重绘一帧）
            let x = px(40.0 + (i as f32 * 13.0) % 300.0);
            let y = px(lh * ((i % 15) as f32 + 0.5));
            cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
            let t0 = Instant::now();
            cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
            cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.run_until_parked();
            clicks.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        // 拖选：按下 → 移动到右侧 → 抬起（移动那步一帧，量「拖选 → 落帧」）
        let mut drags: Vec<f64> = Vec::with_capacity(N);
        for i in 0..N {
            let y = px(lh * ((i % 15) as f32 + 0.5));
            let x1 = px(40.0);
            let x2 = px(40.0 + 80.0 + (i as f32 * 5.0) % 100.0);
            cx.simulate_mouse_move(point(x1, y), MouseButton::Left, mods);
            cx.simulate_mouse_down(point(x1, y), MouseButton::Left, mods);
            let t0 = Instant::now();
            cx.simulate_mouse_move(point(x2, y), MouseButton::Left, mods);
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.simulate_mouse_up(point(x2, y), MouseButton::Left, mods);
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.run_until_parked();
            drags.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        // 可选项：端到端验证探针在 paint 末尾结算 OP 行（WY_TRACE 同框架）。
        if let Ok(out) = std::env::var("BENCH_WY_TRACE_OUT") {
            unsafe { std::env::set_var("WY_TRACE", &out) };
            let _ = std::fs::remove_file(&out);
            let x = px(60.);
            let y = px(lh * 1.5);
            cx.simulate_mouse_move(point(x, y), MouseButton::Left, mods);
            cx.simulate_mouse_down(point(x, y), MouseButton::Left, mods);
            cx.simulate_mouse_up(point(x, y), MouseButton::Left, mods);
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.run_until_parked();
            let body = std::fs::read_to_string(&out).unwrap_or_default();
            assert!(
                body.lines().any(|l| l.contains("kind=ed_click") && l.contains("status=done")),
                "WY_TRACE 应在 paint 末尾结算 ed_click 行:\n{body}"
            );
            unsafe { std::env::remove_var("WY_TRACE") };
        }
        let stat =
            |v: &mut Vec<f64>| -> (f64, f64, f64) {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            (
                v[0],
                v[v.len() / 2],
                v[(v.len() as f64 * 0.95) as usize - 1],
            )
        };
        let (c_min, c_med, c_p95) = stat(&mut clicks);
        let (d_min, d_med, d_p95) = stat(&mut drags);
        println!("==== 点击/拖选 → 落帧墙钟（debug，headless；真机以 WY_TRACE 的 OP total= 行为准） ====");
        println!("  单击(ed_click) N={N}: min={c_min:.3}ms median={c_med:.3}ms p95={c_p95:.3}ms");
        println!("  拖选(ed_drag)  N={N}: min={d_min:.3}ms median={d_med:.3}ms p95={d_p95:.3}ms");
    }


/// 回归：首帧绘制/指标准备**之前**的 `scroll_to_line`（阅读进度恢复在 apply_text_restore
/// 经 on_next_frame 触发，先于新鲜编辑区元素首帧 paint → `line_height` 仍 0）不得把目标
/// 行按回退行高 1.0 换算成 px 写进 `desired_scroll`——否则首个真实指标落地时
/// `apply_desired_to_window` 把 `N×1px` 重映射到 `N/真实行高` 行（真机「md 重开：编辑区
/// 被拉回顶端 47→2」根因，rp_diag：apply after=47 → 下一帧 check top_line=2；headless
/// 测不出因为它给帧前指标已就绪）。修复 = 未就绪只暂存**逻辑行**，指标就绪后按真实
/// 行高落地（`refresh_metrics` 消费 `pending_scroll_line`）。
#[gpui::test]
fn early_line_scroll_survives_first_metrics_resolution(cx: &mut TestAppContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let text = (0..89)
        .map(|i| format!("第 {i} 行"))
        .collect::<Vec<_>>()
        .join("\n");
    // 无窗口创建编辑器：绝不触发首帧 render → 指标未就绪（line_height==0）保真。
    let ed = cx.update(|cx| {
        let ed = cx.new(|cx| {
            let mut e = CodeEditor::new(cx);
            e.set_text(&text);
            e
        });
        ed.update(cx, |e, _| e.scroll_to_line(47));
        assert_eq!(
            ed.read(cx).test_desired_scroll_px(),
            0.,
            "指标未就绪时 scroll_to_line 不得写 desired（防 px 错拍）"
        );
        ed
    });
    // 挂进窗口渲染：首帧 `refresh_metrics` 解析真实行高并按真实行高落地暂存逻辑行——
    // 视口顶必须停在源码行 47。
    let (host, cx) = cx.add_window_view(|_window, _cx| Host { ed: ed.clone() });
    for _ in 0..6 {
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let top = cx.update(|_, cx| host.read(cx).ed.read(cx).viewport_top_line());
    assert_eq!(
        top, 47,
        "首帧前滚到 47：指标准备后视口顶应仍=47（不被 px 重映射回拢）"
    );
}

#[gpui::test]
fn hscrollbar_overlay_container_flush_to_editor_bottom(cx: &mut TestAppContext) {
    // 结构护栏（非 TDD 复现——评审 stash 实证本量法在修复前后皆绿）：横向滚动条叠层
    // `#ce-hscrollbar-overlay`（`absolute inset_0`，render.rs hscrollbar_overlay）必须
    // 撑满并贴住 `#code-editor` 底边。若有人给编辑区/叠层加底部 padding、或父容器
    // 不给足高，此护栏即红。
    //
    // ⚠️ 本护栏**不**测横条自身的可见贴底（滑块/轨道胶囊交叉轴底缘）——叠层底 ==
    // 编辑区底只是该可见贴底的几何前提；横条贴底行为本身由 `ui::scrollbar` 单测
    // `geom` 锁（水平贴底精确定位、旧几何会红）。两层各司其职，勿把本护栏当复现。
    let text = "x".repeat(500);
    let (_host, cx) = open(cx, &text);

    // 横向溢出确证：500 个 x 远超一屏（>1920px）→ 滚动条轨道几何存在（几何存在才有绘制）。
    let wide = cx
        .debug_bounds("ce-hscrollbar-overlay")
        .expect("横向滚动条叠层应渲染");
    let editor = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    assert!(
        wide.size.width > px(0.) && wide.size.height > px(0.),
        "叠层应撑满编辑区（{wide:?}）"
    );

    // 结构不变式：叠层（其中水平 Scrollbar 的 viewport）底缘 == 编辑区底缘。
    let track_bottom = wide.bottom();
    let area_bottom = editor.bottom();
    let layout_gap = (area_bottom - track_bottom).max(px(0.));
    eprintln!(
        "[HSCROLL] editor.bottom={:?} overlay.bottom={:?} overlay.h={:?} editor.h={:?}",
        area_bottom,
        track_bottom,
        wide.size.height,
        editor.size.height
    );
    assert!(
        layout_gap < px(1.),
        "横向滚动条叠层底未贴编辑区底边：空隙 {layout_gap:?}"
    );
}

/// 横向滚动条 thumb **拖动实时跟随**（复现/回归，先红后绿）：从中间横滚位置把 thumb
/// 拖到最左（开头）时，**未松手**编辑区画面就应实时跟随（编辑器最近一次以新
/// `h_handle.offset()` 重绘）。根因：thumb 拖动只记 `pending_target`、由 `ui::Scrollbar`
/// prepaint 每帧 `set_offset` 落地——落地在绘制树 prepaint，已晚于本帧 `render()` 读偏移；
/// 且 prepaint 内的 `cx.notify(view_id)` 在 draw 相位被 gpui 吞掉（`invalidate_view` 仅
/// `draw_phase == None` 生效）→ 编辑器不重绘、画面停在旧横滚位置，直到下一次 notify
/// （下一 mousemove / 松手）才跳到新位置（表现为「松开才跳」）。
/// 判别式：撤掉 `ui::scrollbar.rs` mousemove 的同步 `set_offset` → 本测试红
/// （`test_hscroll_cols` 仍是中间值，画面未跟随）。
#[gpui::test]
fn hscrollbar_thumb_drag_follows_content_live(cx: &mut TestAppContext) {
    // 400 个 x ≈ 3200px 远超视口 → 横向滚动条产生。
    let text = "x".repeat(400);
    let (host, cx) = open(cx, &text);
    // 从中间横滚位置起拖（贴近真实：用户滚动到中段后把 thumb 拖回开头）。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_set_hscroll(60));
    });
    settle(cx);

    let overlay = cx
        .debug_bounds("ce-hscrollbar-overlay")
        .expect("横向滚动条叠层应渲染");
    let container = overlay.size.width.as_f32();
    let (off0, max_off) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        (
            ed.read(cx).test_hscroll_px(),
            ed.read(cx).test_hscroll_max_px(),
        )
    });
    assert!(max_off > 0.0, "宽行应有横向量程");
    assert!(off0 > 0.0, "已横滚到中段");

    // 按 `ui::Scrollbar::geom` 公式反算 thumb 命中盒中心（水平条：底缘 16px 轨道，
    // 长轴左端缩进 inset 4，起点 = thumb_start；命中长 = thumb_len − 2×inset）。
    let scroll_area = container + max_off;
    let thumb_len = (container / scroll_area * container).max(48.0);
    let travel = (container - thumb_len).max(0.0);
    let frac = (off0 / max_off).clamp(0.0, 1.0);
    let start = travel * frac;
    let hit_len = (thumb_len - 8.0).max(0.0);
    let grab_x = overlay.left() + px(4.0 + start + hit_len / 2.0);
    let grab_y = overlay.bottom() - px(8.0);
    let mods = Modifiers::default();

    // 按在 thumb 上 → 起拖拽（offset 原地不变）。
    cx.simulate_mouse_down(point(grab_x, grab_y), MouseButton::Left, mods);
    // 未松手：拖到轨道最左 → 目标 = 开头（offset.x → 0）。
    let far_left = overlay.left() + px(1.0);
    cx.simulate_mouse_move(point(far_left, grab_y), MouseButton::Left, mods);
    // 只依赖事件触发的测试模式自动 draw（`simulate_event` 内部已 run_until_parked）；
    // 不模拟松手——验证「拖动中」就跟随。

    // 断言：拖动中编辑器最近一次 render 就应以「开头」的偏移重绘（实时跟随）。
    let cols = cx.update(|_, cx| host.read(cx).ed.read(cx).test_hscroll_cols());
    assert_eq!(
        cols, 0,
        "拖动中内容应实时跟随到开头（未松手 test_hscroll_cols 应=0），不能等松开才跳：got {cols}"
    );
    let px_now = cx.update(|_, cx| host.read(cx).ed.read(cx).test_hscroll_px());
    assert!(
        px_now < 1.0,
        "句柄偏移在拖动中应已落到开头：px_now={px_now}"
    );
}

/// guidefix 1-16 是**故意错乱**夹具（K150/K152）：禁逐行期望对齐，只做不变式断言。
/// 块体模型不变式（2026-11-14 用户实测口径）：逐 0idx 行断言引擎
/// `test_active_guide_group` == 独立侧 `block_active_guide_port`（同算法；「任一行关联 P
/// 或 None」——P = 块体模型 1/2/3 关联括对，体区间 = `[open+1, close)` 半开；None 则两边
/// 同为 None）；Some 时体区间非空 `first < last` 且不越界（last ≤ vcount）。
#[gpui::test]
fn indent_guides_active_group_invariants_on_messy_fixture(cx: &mut TestAppContext) {
    let text = guidefix_fixture_text();
    let (host, cx) = open(cx, text);
    let vcount = cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().visual_line_count());
    assert!(vcount > 0, "guidefix 应有可视行");
    let nrows = (text.split('\n').count()).min(vcount);
    for caret_vis in 0..nrows {
        set_caret_row(&host, cx, caret_vis);
        let engine =
            cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
        let port = block_active_guide_port(text, caret_vis);
        assert_eq!(
            engine, port,
            "行 {caret_vis}: 引擎 ≠ 块体模型 port（乱夹具任一行同算法）"
        );
        if let Some((_col, f, l)) = engine {
            assert!(
                f < l && l <= vcount,
                "行 {caret_vis}: 体区间 [{f},{l}) 应非空且不越界（vcount={vcount}）"
            );
        }
    }
}

/// 块体模型（guidefix 乱夹具）：点 0idx12（尾部 `z1();`）→ 关联括对 = 严格含 12 的最内块
/// `if x1`（open2/close13，depth 最大）→ 体 `[visual(2)+1, visual(13))` = [3,13)、列 = 引导列 4
/// → (4, 3, 13)（整块体点亮，不再「只亮孤立光标连续段」）。
#[gpui::test]
fn indent_guides_active_repro_deep_row_isolated_segment_only(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, guidefix_fixture_text());
    set_caret_row(&host, cx, 12);
    let group = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
    assert_eq!(
        group,
        Some((4, 3, 13)),
        "点 0idx12 → 块体模型：if x1 块体 [3,13)（z1(); 所在最内块体）"
    );
    assert_ne!(group, Some((4, 6, 8)), "非 if x==1 块体（0idx6/7 那个块）");
    assert_ne!(group, Some((4, 12, 13)), "非「仅光标连续段」旧语义");
}

// ---------------------------------------------------------------------------
// 缩进引导线 active 视觉（块体模型 = 括号块体高亮，2026-11-14 用户 3 夹具实测唯一真值；
// 顶部 L 横线 active_line_marker_overlay 已删，仅剩 active 竖线灰系高亮，见 layout.rs 颜色口径）
// ---------------------------------------------------------------------------

/// 更深嵌套多行块（块体模型 TDD 期望表）：`fn main(){\n let a=1;\n if b==2 {\n x1();\n
/// x2();\n }\n let c=3;\n}`。配对 fn(0,7,d0)、if(2,5,d1)：
/// - r0（fn 开行）→ ① open==0 → fn 体 [1,7) col0；r1（let a）/ r6（let c）→ ② fn 严格含
///   → fn 体 [1,7) col0；
/// - r2（if 开行）→ ① open==2 → if 体 [3,5) col4；r3/r4（x1/x2）→ ② 最内 if；
/// - r5（if `}`）→ ② fn 严格含 5（if 不含闭行）→ fn 体 [1,7) col0；
/// - r7（fn `}`）→ ③ close==7 → fn 体 [1,7) col0。
#[gpui::test]
fn indent_guides_active_group_nested_clean_fixture(cx: &mut TestAppContext) {
    let text = "fn main() {\n    let a = 1;\n    if b == 2 {\n        x1();\n        x2();\n    }\n    let c = 3;\n}";
    let (host, cx) = open(cx, text);
    let cases: &[(usize, Option<(usize, usize, usize)>)] = &[
        (0, Some((0, 1, 7))), // ① fn 开行 → fn 体
        (1, Some((0, 1, 7))), // ② fn 严格含 → fn 体
        (2, Some((4, 3, 5))), // ① if 开行 → if 体
        (3, Some((4, 3, 5))), // ② 最内 if
        (4, Some((4, 3, 5))), // ② 最内 if
        (5, Some((0, 1, 7))), // if `}` → ② fn 严格含 → fn 体
        (6, Some((0, 1, 7))), // ② fn 严格含 → fn 体
        (7, Some((0, 1, 7))), // ③ fn `}` → fn 体
    ];
    for &(row, want) in cases {
        set_caret_row(&host, cx, row);
        let group = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
        assert_eq!(
            group,
            want,
            "行 {row}（=1基{}）group 期望 {want:?}（块体模型）",
            row + 1
        );
    }
}

/// **块体模型端口**（测试锚，2026-11-14 用户 3 夹具实测唯一真值）：与引擎
/// `active_pair` / `active_guide_group` 同算法的独立侧实现（配对复用 `fold::scan_bracket_pairs`
/// = 与引擎同口径的缩进分层配对；模型 1/2/3 + 体区间 + 列独立推演）。
/// 输入整段文本 + 0idx 逻辑行 r，返回 `(列, 体首可视, 体末可视+1)`（无折叠时可视行==逻辑行）：
/// - 关联 P：① open_line == r ② open_line < r < close_line（严格含，最内块）③ close_line == r
///   ——按序取首个非空层，各层取 depth 最大者；无 → None。
/// - 列 = `guide_pair_column` 同式（min(开列 units, 闭列 units, 对内最小非闭缩进+1)）。
/// - 体 = `[open+1, close)` 半开（不含括号两行）；体空 → None。
fn block_active_guide_port(text: &str, r: usize) -> Option<(usize, usize, usize)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    let pairs = crate::editor::fold::scan_bracket_pairs(
        |i: usize| {
            lines
                .get(i)
                .map(|s| gpui::SharedString::from(*s))
                .unwrap_or_else(|| gpui::SharedString::new_static(""))
        },
        n,
    );
    use crate::editor::fold::BracketPair;
    // 列（与引擎 `guide_pair_column_fields` 同式）。
    let units_upto = |line: usize, byte_col: usize| -> usize {
        let s = lines.get(line).copied().unwrap_or("");
        let upto = byte_col.min(s.len());
        s[..upto]
            .chars()
            .map(crate::editor::buffer::char_width_units)
            .sum()
    };
    let inner_min_noncloser = |open: usize, close: usize| -> Option<usize> {
        const CAP: usize = 1024;
        if close.saturating_sub(open).saturating_sub(1) > CAP {
            return None;
        }
        let mut min: Option<usize> = None;
        for rr in (open + 1)..close {
            let s = lines.get(rr).copied().unwrap_or("");
            let t = s.trim_start();
            if t.is_empty() {
                continue;
            }
            match t.as_bytes()[0] {
                b'}' | b')' | b']' => continue,
                _ => {}
            }
            let u = crate::editor::fold::leading_indent(s).units();
            min = Some(min.map_or(u, |m| m.min(u)));
        }
        min
    };
    let pair_col = |p: &BracketPair| -> usize {
        let o = units_upto(p.open_line, p.open_col);
        let c = units_upto(p.close_line, p.close_col);
        match inner_min_noncloser(p.open_line, p.close_line) {
            Some(m) => o.min(c).min(m + 1),
            None => o.min(c),
        }
    };
    // 块体模型 1/2/3：按序取首个非空层，各层取 depth 最大（`block_pick_max_pair`）。
    let step1: Vec<&BracketPair> = pairs.iter().filter(|p| p.open_line == r).collect();
    let chosen = if !step1.is_empty() {
        block_pick_max_pair(step1)
    } else {
        let step2: Vec<&BracketPair> = pairs
            .iter()
            .filter(|p| p.open_line < r && r < p.close_line)
            .collect();
        if !step2.is_empty() {
            block_pick_max_pair(step2)
        } else {
            let step3: Vec<&BracketPair> = pairs.iter().filter(|p| p.close_line == r).collect();
            block_pick_max_pair(step3)
        }
    }?;
    let first = chosen.open_line + 1;
    if first >= chosen.close_line {
        return None; // 体空
    }
    Some((pair_col(chosen), first, chosen.close_line))
}

/// `block_active_guide_port` 的共享取大：候选取 depth 最大（跳过过期对；等 depth 保留首个，
/// 与引擎 `active_pair` 的 `pick_max_depth` 同约定）。
fn block_pick_max_pair<'a>(
    cands: Vec<&'a crate::editor::fold::BracketPair>,
) -> Option<&'a crate::editor::fold::BracketPair> {
    let mut best: Option<&'a crate::editor::fold::BracketPair> = None;
    for p in cands {
        if p.open_line >= p.close_line {
            continue;
        }
        match best {
            None => best = Some(p),
            Some(b) if b.depth < p.depth => best = Some(p),
            _ => {}
        }
    }
    best
}

/// 过期括对列号（编辑后仍指向旧字节位置、非字符边界）喂 `guide_col_prefix_units`
/// 不得 panic（K143 式渲染帧崩溃保卫）：`byte_col` 落多字节字符内部 → 先夹到字符
/// 边界再按前缀计宽。
#[gpui::test]
fn guide_col_prefix_units_snaps_non_char_boundary_col(cx: &mut TestAppContext) {
    // 「中文测试」："中"3B/宽2、"文"3B/宽2、"测"3B/宽2、"试"3B/宽2。字节 2 落在
    // 「中」（0..3）内部 = 非字符边界。
    let (host, cx) = open(cx, "中文测试");
    // 非字符边界列（2=「中」第 3 字节中间）→ floor_char_boundary(2)=0 → 行首前缀 0 格。
    let u = cx.update(|_, cx| host.read(cx).ed.read(cx).test_guide_col_prefix_units(0, 2));
    assert_eq!(u, 0, "非字符边界列号应夹到前一字符边界（行首）计宽，实际 {u}");
    // 恰在字符边界（3=「中」尾）→ 前缀宽 = 「中」2 格。
    let u = cx.update(|_, cx| host.read(cx).ed.read(cx).test_guide_col_prefix_units(0, 3));
    assert_eq!(u, 2, "「中」前缀宽 2 格，实际 {u}");
    // 越界列号（> 行字节长）→ 夹到行尾（行尾恒为字符边界）。
    let u = cx.update(|_, cx| host.read(cx).ed.read(cx).test_guide_col_prefix_units(0, 100));
    assert_eq!(u, 8, "越界列号夹到行尾（四字各 2 格）总宽 8，实际 {u}");
}

/// **zip 锚：引擎 `active_guide_group` == `block_active_guide_port`**（2026-11-14 用户 3 夹具
/// 实测唯一真值；块体模型 1/2/3 + 体区间 `[open+1, close)`），覆盖 干净/嵌套/乱夹具/
/// guidefix2/空白行/深缩进全部内容行。任何一行分叉 = 引擎与 block_port 之一有 bug（两边同
/// 算法、彼此对拍——「两者不符就是实现 bug」）。
#[gpui::test]
fn active_guide_group_matches_block_port(cx: &mut TestAppContext) {
    let fixtures: &[&str] = &[
        // 干净单/多层（真值表 focus）
        "fn main() {\n    if a==1 {\n        foo();\n        bar();\n    }\n    baz();\n}",
        "fn main() {\n    let a = 1;\n    if b == 2 {\n        x1();\n        x2();\n    }\n    let c = 3;\n}",
        "fn main() {\n    bar();\n    baz();\n}",
        // 空白行桥接
        "fn a() {\n    if x {\n        \n    }\n}",
        "fn a() {\n\n    x();\n    y();\n\n}",
        // 深缩进 & 多块同列
        "a() {\n        x();\n        y();\n}\n    z();\n    w();\n",
        // 乱夹具 1-16（不变式；逐行值以 port 为准）
        guidefix_fixture_text(),
        // guidefix2（真实 .rs 文本；块体关键修复：点 div()/链式续行 .id() → fn 体 [2,20)）
        guidefix2_fixture_text(),
    ];
    for text in fixtures {
        let (host, cx) = open(cx, text);
        let vcount = cx.update(|_, cx| host.read(cx).ed.read(cx).test_folds().visual_line_count());
        // 不含幻影尾行（vcount 含尾换行幻影；比较 0..vcount 真实内容行）。
        let content_rows = (text.split('\n').count().max(vcount)).min(vcount);
        for row in 0..content_rows {
            let want = block_active_guide_port(text, row);
            set_caret_row(&host, cx, row);
            let got = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
            assert_eq!(
                got, want,
                "夹具 {text:?} 行 {row}: 引擎 {got:?} ≠ 块体模型 port {want:?}"
            );
        }
    }
}


/// headless 断言用的高级 getter `test_active_guide_group` 曾与渲染**分叉**（getter 已整带、
/// 渲染仍按「含光标可视行的最近段」）。本测试让两条路径
/// **走同一 active 派生**（`active_guide_group()` → flagged 段化），对干净夹具逐关键行断言：
/// flagged 的 hl==true 段换算回 `(列, 行首, 行末+1)` 与 getter group 区间**逐位一致**（整块
/// 体点亮：点 foo()/bar()（0idx2/3）→ if 体 col4 [2,4) 两行都亮、不只光标行；点 0idx4 `}` /
/// 0idx5 baz() → fn 体 col0 [1,6) 整块体亮）。
/// active 竖线灰系高亮（VSCode 默认色）、无顶部横线。
#[gpui::test]
fn indent_guides_render_path_matches_active_group(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if a==1 {\n        foo();\n        bar();\n    }\n    baz();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    // (光标 0idx 行, 期望整块体 hl 段 [(列, 行首, 行末半开)])——对照
    // zip 锚 `active_guide_group_matches_block_port`（块体模型真值表）：
    //   0idx0（fn 开行）/ 0idx4（if `}`，fn 严格含）/ 0idx5（baz）→ fn 体 col0 [1,6)；
    //   0idx1（if 开行）~ 0idx3 → if 体 col4 [2,4)（foo/bar 两行都亮，不只光标行）。
    // 关键覆盖：渲染路径须与 getter 同源同值（K153 封口），含 ① 开行（0idx0/1 → 该块体）
    // 与闭行归外/自身块体（0idx4 → fn）——封口防两路径再分叉。
    let cases: &[(usize, &[(usize, usize, usize)])] = &[
        (0, &[(0, 1, 6)]),
        (1, &[(4, 2, 4)]),
        (2, &[(4, 2, 4)]),
        (3, &[(4, 2, 4)]),
        (4, &[(0, 1, 6)]),
        (5, &[(0, 1, 6)]),
    ];
    for &(row, want) in cases {
        set_caret_row(&host, cx, row);
        let (flag_hl, group) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            // 与渲染（`indentation_guide_overlay`）同式派生 active：group →
            // `(col, 组首, 组末+1, 光标可视行)`。干净夹具无折叠 → 光标可视行 == 0idx 行
            // （与 render 的 `visual_row(logical)` 换算一致）。
            let group = ed.test_active_guide_group();
            let active = group.map(|(col, f, l_excl)| (col, f, l_excl, row));
            let segs = ed.test_indent_guide_segments_flagged(
                0, 0.0, lh, 1.0, 2000.0, 4000.0, active,
            );
            // hl==true 段 → (列, 行首, 行末+1)（与 group 区间同半开口径）。
            let flag_hl: Vec<(usize, usize, usize)> = segs
                .into_iter()
                .filter(|(_, _, _, hl)| *hl)
                .map(|(x, y, h, _)| {
                    (
                        (x / cw).round() as usize,
                        (y / pitch).round() as usize,
                        ((y + h) / pitch).round() as usize,
                    )
                })
                .collect();
            (flag_hl, group)
        });
        assert_eq!(
            flag_hl.as_slice(),
            want,
            "行 {row}: 渲染路径 hl 段应整组 {want:?}（不只光标行）; 实际 {flag_hl:?}"
        );
        let want_group: Vec<(usize, usize, usize)> = group
            .map(|(c, f, l_excl)| vec![(c, f, l_excl)])
            .unwrap_or_default();
        assert_eq!(
            flag_hl.as_slice(),
            want_group.as_slice(),
            "行 {row}: 渲染路径 hl 段应 == getter group 区间（两条路径同规则）; \
             {flag_hl:?} vs {want_group:?}"
        );
    }
}

/// 旧运行时 `guide_inner_min_noncloser` 的**测试参照**（生产路径已删、仅测试区保留，
/// K153 单源——生产只走预存字段，旧算法留在测试作 parity 唯一参照，防复刻走样/双路径漂移）：
/// 体内（`开+1 .. 闭−1`）最小「非闭行缩进 units」，跳过空行与「首非空白为 `} ) ]`」的行
/// （closer，不参与列下吸）；跨度 > 1024（防退化）或无合格行 → `None`（= +∞）。
/// 返回 `usize` 口径与预存字段（`u32`）语义一致。
fn guide_inner_min_noncloser_ref(rope: &ropey::Rope, open: usize, close: usize) -> Option<usize> {
    const INNER_SCAN_CAP: usize = 1024;
    if close.saturating_sub(open).saturating_sub(1) > INNER_SCAN_CAP {
        return None;
    }
    let mut min: Option<usize> = None;
    for r in (open + 1)..close {
        let s = crate::editor::buffer::line_shared(rope, r);
        let s = s.as_ref();
        let t = s.trim_start();
        if t.is_empty() {
            continue;
        }
        let first = t.as_bytes()[0];
        if first == b'}' || first == b')' || first == b']' {
            continue;
        }
        let units = crate::editor::fold::leading_indent(s).units();
        min = Some(min.map_or(units, |m| m.min(units)));
    }
    min
}

/// **落地期预存字段 parity**（K153 单源 / K160）：对全部夹具/支线的每对 `BracketPair`，
/// 断言 `guide_body_min_units`（折叠表扫描/增量期算好、帧内 O(1) 只读）== 旧运行时算法的
/// 结果（[`guide_inner_min_noncloser_ref`] 参照，与生产旧实现逐字节同语义）。覆盖：干净多层、
/// 单行块、欠缩进体内、深嵌套、多空行块、巨型括对（600 内行有值 / >1024 内行 → cap None）、
/// 乱夹具（guidefix / guidefix2）。生产只留字段这一个真值源——旧算法生产路径已删。
#[gpui::test]
fn guide_body_min_units_matches_old_runtime_parity(cx: &mut TestAppContext) {
    // 巨型括对：600 内行（<1024 → 应算值）；另 1100 内行（>1024 → cap → None）。
    let giant = {
        let mut t = String::from("fn big() {\n");
        for _ in 0..600 {
            t.push_str("    x();\n");
        }
        t.push('}');
        t
    };
    let giant_capped = {
        let mut t = String::from("fn big() {\n");
        for _ in 0..1100 {
            t.push_str("    x();\n");
        }
        t.push('}');
        t
    };
    let texts: Vec<String> = vec![
        // 干净多层（块体模型共源夹具）
        "fn main() {\n    if a==1 {\n        foo();\n        bar();\n    }\n    baz();\n}".into(),
        // 单行块 + 欠缩进体内（下拉列）
        "fn a() {\n y();\n    z();\n}".into(),
        // 深嵌套 + 同列多块
        "a() {\n        x();\n        y();\n}\n    z();\n    w();\n".into(),
        // 空行桥接 / 空体
        "fn a() {\n\n    x();\n    y();\n\n}".into(),
        "fn a() {\n    if x {\n        \n    }\n}".into(),
        // 闭行首更深的体内行 + 注释/字符串行（旧实现不跳过注释——仅列首缩进，须逐位对齐）
        "fn a() {\n  // comment\n    x();\n}".into(),
        // 乱夹具 / 真实 .rs
        guidefix_fixture_text().into(),
        guidefix2_fixture_text().into(),
        giant,
        giant_capped,
    ];
    for text in &texts {
        let (host, cx) = open(cx, text);
        let rope = ropey::Rope::from_str(text);
        let pairs = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_pairs().to_vec());
        assert!(
            !pairs.is_empty(),
            "夹具应至少有一对跨行括对（{text:?}; 前 {} 字）",
            text.chars().take(40).collect::<String>()
        );
        for p in &pairs {
            let want = guide_inner_min_noncloser_ref(&rope, p.open_line, p.close_line);
            let got = p.guide_body_min_units.map(|u| u as usize);
            assert_eq!(
                got, want,
                "夹具 {text:?} 配对 ({},{})：预存字段 {got:?} ≠ 旧运行时算法 {want:?}",
                p.open_line, p.close_line
            );
        }
    }
}

/// **性能旁证**（仅打印、不落断言；`#[ignore]` 手动跑）——F3 级巨型括对（600 内行）下：
/// ① 旧运行时算法一次「逐内行 line_shared」耗时（示意旧路径逐帧 ×3 消费方的历史成本量级）；
/// ② 新路径 `test_bracket_guide_segments` 整趟（视口窗口 + `guide_pair_column` O(1) 读字段 +
/// 段合并）多轮中位。跑法：`cargo test -p editor guide_body_min_units_render_probe -- --ignored --nocapture`。
#[gpui::test]
#[ignore]
fn guide_body_min_units_render_probe(cx: &mut TestAppContext) {
    use std::time::Instant;
    let mut text = String::from("fn f() {\n");
    for _ in 0..600 {
        text.push_str("    x();\n");
    }
    text.push_str("}");
    let (host, cx) = open(cx, &text);
    let (_, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pairs = cx.update(|_, cx| host.read(cx).ed.read(cx).test_bracket_pairs().to_vec());
    assert_eq!(pairs.len(), 1, "巨型括对应只产 1 对: {pairs:?}");
    let p = pairs[0];
    // ① 旧运行时逐内行扫（测试参照 = 历史逐帧行为量级）。
    let rope = ropey::Rope::from_str(&text);
    let t0 = Instant::now();
    let _ref_min = guide_inner_min_noncloser_ref(&rope, p.open_line, p.close_line);
    let ref_elapsed = t0.elapsed();
    eprintln!(
        "[PROBE] 旧运行时逐内行扫一次 (pair {}-{}): {:?} —— 旧路径逐帧 ×3 消费方 ≈3× 此值",
        p.open_line, p.close_line, ref_elapsed
    );
    // ② 新路径整趟（O(1) 读字段）多轮中位。
    let mut samples = Vec::new();
    for _ in 0..30 {
        let t1 = Instant::now();
        let segs = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_bracket_guide_segments(
                0,
                0.0,
                lh,
                1.0,
                2000.0,
                4000.0,
                config::layout::BracketGuidesMode::All,
            )
        });
        samples.push(t1.elapsed());
        assert!(!segs.is_empty(), "巨型括对应产竖线");
    }
    samples.sort();
    eprintln!(
        "[PROBE] 新路径 test_bracket_guide_segments 整趟（30 次中位）: {:?}",
        samples[samples.len() / 2]
    );
}

/// 把光标移到 0idx 行 `row`（`set_selection_range` 同生产路径，方向键/点击同样派生）。
fn set_caret_row(host: &Entity<Host>, cx: &mut VisualTestContext, row: usize) {
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(row, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
    });
    settle(cx);
}

/// 缩进引导线两色完全对齐 VSCode 默认主题（2026-11-14，用户口径）：
/// - 亮（Light+）非 active `guide_inactive` = #D3D3D3、active `guide_active` = #939393；
/// - 暗（Dark+）非 active = #404040、active = #707070。
/// 通过 `Theme::set(Dark)` + `settle` 切主题后重渲染读回（`refresh_metrics` 每帧无条件写颜色
/// 字段，主题切换下一帧生效）——同 `indent_guides_render_path_matches_active_group` 的 getter
/// 用法；渲染路径与 getter 同源（K153 封口：布局只走 `guide_inactive`/`guide_active`）。
#[gpui::test]
fn indent_guides_colors_match_vscode_default(cx: &mut TestAppContext) {
    let (host, cx) = open(cx, "fn a() {\n    x();\n}");
    focus(&host, cx);
    settle(cx);
    let read_colors = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_guide_colors())
    };
    // 默认亮主题：VSCode Light+ 灰。
    let (g, a) = read_colors(cx);
    let want_g: gpui::Hsla = gpui::rgb(0xd3d3d3).into();
    let want_a: gpui::Hsla = gpui::rgb(0x939393).into();
    assert_eq!(g, want_g, "亮非 active = VSCode Light+ #D3D3D3");
    assert_eq!(a, want_a, "亮 active = VSCode Light+ #939393");
    // 切暗主题 → 重渲染 → VSCode Dark+ 灰。
    cx.update(|_, cx| ui::theme::Theme::set(ui::theme::ThemeMode::Dark, cx));
    settle(cx);
    let (g, a) = read_colors(cx);
    let want_g: gpui::Hsla = gpui::rgb(0x404040).into();
    let want_a: gpui::Hsla = gpui::rgb(0x707070).into();
    assert_eq!(g, want_g, "暗非 active = VSCode Dark+ #404040");
    assert_eq!(a, want_a, "暗 active = VSCode Dark+ #707070");
}

/// 把光标移到 0idx 行 `row`、字符列 `col`（字节偏移；`offset_for_line_col` 同生产定位路径，
/// 方向键/点击同样派生，供 `active_pair` 严格内含用例）。
fn set_caret_row_col(host: &Entity<Host>, cx: &mut VisualTestContext, row: usize, col: usize) {
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(row, col));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
    });
    settle(cx);
}

/// 括号引导线按 `depth % 3` 循环池上色（第 3 片，VSCode bracket guides）——**异 depth 段
/// 不合并**、各自成段并各自取色。干净夹具两层，演算（guide_pair_column = min(开列, 闭列,
/// 对内最小非闭缩进+1)，HEAD=TAIL=0）：
///   `fn a{`(0,c4)  `    if x{`(1,c8)  `        y();`(2)  `    }`(3,c4)  `}`(4,c0)
///   - 外层 fn a（depth0）：min(4, 0)=0 → col0；
///   - 内层 if x（depth1）：min(8, 4)=4 → col4。
/// 断言每段的 depth/列与「渲染同源」的 `test_bracket_guide_color(depth, active)` 对上
/// （getter 与渲染同式：palette[depth%3] · alpha 0.3/1.0）。
#[gpui::test]
fn bracket_guides_colored_by_depth(cx: &mut TestAppContext) {
    let text = "fn a{\n    if x{\n        y();\n    }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let (segs, colors) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let segs = ed.test_bracket_guide_segments_flagged(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        );
        let colors = (0..3)
            .map(|d| (ed.test_bracket_guide_color(d, false), ed.test_bracket_guide_color(d, true)))
            .collect::<Vec<_>>();
        (segs, colors)
    });
    // 两个括对（异 depth）各自成段：col0 depth0 + col4 depth1。
    // 光标默认 (0,0) = fn 开行 → 块体模型 ① 关联 fn → fn 段 active（hl=true）、if 段 inactive。
    assert_eq!(segs.len(), 2, "两层括对 → 两根竖线（异 depth 不合并）");
    let norm: Vec<(i64, usize, bool)> = segs
        .iter()
        .map(|(x, _, _, d, hl)| ((x / cw).round() as i64, *d, *hl))
        .collect();
    assert!(
        norm.contains(&(0, 0, true)),
        "col0 段应为 depth0 且 active（光标在 fn 开行，块体模型 ①）: {norm:?}"
    );
    assert!(
        norm.contains(&(4, 1, false)),
        "col4 段应为 depth1 且 inactive: {norm:?}"
    );
    // 颜色：active 段 = test_bracket_guide_color(depth, true) alpha 1.0；inactive 段 =
    // test_bracket_guide_color(depth, false) alpha 0.3；深度间不同色。
    let col_of = |d: usize| colors[d].0;
    assert!(
        col_of(0) != col_of(1),
        "palette[depth%3] 按深度取色应互异（VSCode 3 色循环池）"
    );
    for &(_, d, hl) in &norm {
        if hl {
            let c_act = colors[d].1;
            assert_eq!(c_act.a, 1.0, "active 段 alpha = 1.0（depth {d}）");
        } else {
            let c_in = colors[d].0;
            assert_eq!(c_in.a, 0.3, "inactive 段 alpha = 0.3（depth {d}）");
        }
    }
    // active 仅抬 alpha、hue/sat/light 与 inactive 同源（块体活跃段 getter 公式覆盖）。
    let (c_in, c_act) = colors[0];
    assert_eq!(
        (c_act.h, c_act.s, c_act.l),
        (c_in.h, c_in.s, c_in.l),
        "active 只改 alpha，不改 hue/sat/light"
    );
    assert_eq!(c_act.a, 1.0, "active 段 alpha = 1.0");
}

/// E3 封口（K153，2026-11-14）：bracket 竖线取色 = `bracket_guide_color` 单源。渲染竖线
/// 段（`bracket_guide_overlay` 内现直调 `bracket_guide_color(palette, depth, active)`）、
/// 钩线（active）、active 缩进高亮（`active_guide_highlight_color` → helper active 色）、
/// 测试 getter（`test_bracket_guide_color`）四处与 helper 输出逐项断言一致，防取色公式
/// 再散写分叉（呼应 `indent_guides_render_path_matches_active_group` 的封口姿势：渲染
/// 路径与 getter 走同一公式）。
#[gpui::test]
fn bracket_guide_color_render_path_matches_helper(cx: &mut TestAppContext) {
    use crate::editor::view::bracket_guide_color;
    // 两层括对干净夹具：fn col0（depth0）+ if col4（depth1）。
    let text = "fn a{\n    if x{\n        y();\n    }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    let (palette, seg_cols, getter_cols) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let lh = ed.test_metrics().1.max(1.);
        let palette: [gpui::Hsla; 3] = ed.test_bracket_guide_palette();
        // 渲染竖线段 → 真实产出字段 (depth, active)：render.rs:376 竖线条即消费自本路径的
        // 这些字段计算颜色（`bracket_guide_color(&palette, depth, active)`）。
        let segs = ed.test_bracket_guide_segments_flagged(
            0,
            0.0,
            lh,
            1.0,
            1200.0,
            1000.0,
            config::layout::BracketGuidesMode::All,
        );
        let seg_cols: Vec<(usize, bool, gpui::Hsla)> = segs
            .iter()
            .map(|&(_, _, _, d, hl)| (d, hl, bracket_guide_color(&palette, d, hl)))
            .collect();
        // getter / 测试锚路径 = test_bracket_guide_color（现直调 helper；全 (depth, active)）。
        let getter_cols: Vec<(usize, bool, gpui::Hsla)> = (0..3)
            .flat_map(|d| {
                [
                    (d, false, ed.test_bracket_guide_color(d, false)),
                    (d, true, ed.test_bracket_guide_color(d, true)),
                ]
            })
            .collect();
        (palette, seg_cols, getter_cols)
    });
    // **独立真值锚**（不经过 helper/getter，逐字写预重构公式）：任何消费方若私下改成
    // 另一套公式（palette[d%2]、其他 alpha 等），对照真值必红——否决「helper 镜像 helper」
    // 空转（评审 NEEDS-CHANGES #1）。hue/sat/light 同源、active 只抬 alpha。
    let truth = |depth: usize, active: bool| -> gpui::Hsla {
        let c = palette[depth % 3];
        if active {
            c.opacity(1.0)
        } else {
            c.opacity(0.3)
        }
    };
    // 两层括对 → 两根竖线（异 depth 不合并）。渲染侧（真实段字段 → helper 输出）逐段
    // 对照独立真值；同时与 getter 交叉（两条路径各自 == 真值 → 必相互一致）。
    let getter_map: std::collections::HashMap<(usize, bool), gpui::Hsla> =
        getter_cols.iter().map(|&(d, hl, c)| ((d, hl), c)).collect();
    assert_eq!(seg_cols.len(), 2, "两层括对 → 两根竖线（异 depth 不合并）");
    for &(d, hl, c) in &seg_cols {
        assert_eq!(
            c,
            truth(d, hl),
            "渲染侧取色（真实段 depth {d}, active {hl} → helper）应 == 独立真值公式"
        );
        assert_eq!(
            c,
            getter_map[&(d, hl)],
            "渲染侧取色（真实段 depth {d}, active {hl}）应 == getter 输出（两路径同源封口）"
        );
    }
    // getter 每 (depth, active) 对照真值（getter 与渲染同式同源封口的基础锚）。
    for &(d, hl, c) in &getter_cols {
        assert_eq!(
            c,
            truth(d, hl),
            "getter 色（depth {d}, active {hl}）应 == 独立真值公式"
        );
    }
    // active 缩进高亮（光标行 0 = fn 开行 → 块体模型① fn depth0）== 真值(0, true)。
    let hl_color = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        ed.test_active_guide_highlight_color()
    });
    assert_eq!(
        hl_color,
        truth(0, true),
        "active 引导高亮（fn d0 active 色）应 == 独立真值公式"
    );
}

/// 活动括对由**块体模型**（2026-11-14 用户实测唯一真值）按光标**行号**派生（不再看字符列）：
/// ① open_line == r ② 严格含（open < r < close）最内 ③ close_line == r，各取 depth 最大。
/// 同 4 空格两层夹具 `fn a{\n    if x{\n        y();\n    }\n}`（P0 fn a(0,4,d0)、
/// P1 if x(1,3,d1)）：
/// - r0（fn 开行）→ ① P0；r1（if 开行）→ ① P1；r2（y(); 体）→ ② 最内 P1；
/// - r3（if `}`）→ ② 仅 fn 严格含 → P0（if 闭行归外层）；r4（fn `}` 顶层）→ ③ P0。
#[gpui::test]
fn active_pair_strict_contains(cx: &mut TestAppContext) {
    let text = "fn a{\n    if x{\n        y();\n    }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    let read = |host: &Entity<Host>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_active_pair()
        })
    };
    // r1（if 开行）→ ① open_line==1 → P1（open1/close3/depth1）。
    set_caret_row_col(&host, cx, 1, 5);
    let a = read(&host, cx).expect("if 开行应有活动括对 P1");
    assert_eq!(
        (a.open_line, a.close_line, a.depth),
        (1, 3, 1),
        "if 开行 → ① P1"
    );
    // r2（体内）→ ② 严格含 → 最内 P1。
    set_caret_row_col(&host, cx, 2, 9);
    let a = read(&host, cx).expect("体内应有活动括对");
    assert_eq!(
        (a.open_line, a.close_line, a.depth),
        (1, 3, 1),
        "体内中间应取最内层 P1"
    );
    // r3（if `}`）→ ② 仅 fn 严格含 → P0（闭行归外层）。
    set_caret_row_col(&host, cx, 3, 4);
    let a = read(&host, cx).expect("if 闭行应归外层 P0");
    assert_eq!(
        (a.open_line, a.close_line, a.depth),
        (0, 4, 0),
        "if 闭行 → ② fn 严格含 → P0"
    );
    // r0（fn 开行）→ ① open_line==0 → P0。
    set_caret_row_col(&host, cx, 0, 4);
    let a = read(&host, cx).expect("fn 开行应有活动括对 P0");
    assert_eq!(
        (a.open_line, a.close_line, a.depth),
        (0, 4, 0),
        "fn 开行 → ① P0"
    );
    // r4（fn `}` 顶层）→ ③ close_line==4 → P0。
    set_caret_row_col(&host, cx, 4, 0);
    let a = read(&host, cx).expect("fn 顶层闭行应有活动括对 P0");
    assert_eq!(
        (a.open_line, a.close_line, a.depth),
        (0, 4, 0),
        "fn `}}` → ③ P0"
    );
}

/// 第 4 片：横向钩线—开行底边（active 括对三分支几何之一）。夹具与 brief 同构
/// `fn a(){\n if x{\n y();\n }\n}`，光标在 if 体内 → active 括对 = if 块（open1/close3）。
/// 演算（sf=Render 同 2.0，HEAD=TAIL=0）：
///   - if 引导列 = min(开列5, 闭列1, 对内最小非闭缩进 1+1) = 1；
///   - 开列 5 > 引导列 1 → 开行**底边**横段：左=1·cw、右=5·cw、y=开行下沿（2·pitch）− 半像素；
///   - 闭列 1 == 引导列 1 → 无闭行横段（VSCode endVisibleColumn > guide 才画）；
///   - active 括对唯一 → 只画 if 的钩线（fn a 非 active 不画）。
/// 同时断言竖线段跨度含开行（2026-11-14 第 4 片 A：`[open .. close)`）。
#[gpui::test]
fn bracket_hook_open_bottom_edge(cx: &mut TestAppContext) {
    let text = "fn a(){\n if x{\n y();\n }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    // 光标在 if 体内（0idx 行 2 → inside if 块 [open1, close3)）。
    set_caret_row_col(&host, cx, 2, 1);
    let (cw, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    // 渲染用的吸附行距（sf=2.0 测试平台默认，与 render 的 pitch 同式）。
    let pitch = ((lh * 2.0 - 0.5).ceil()).max(1.0) / 2.0;
    let hairline = 1.0 / 2.0;
    let ap = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_pair());
    assert_eq!(
        (ap.map(|p| p.open_line), ap.map(|p| p.close_line)),
        (Some(1), Some(3)),
        "active 括对应为 if 块"
    );
    let open_hook = cx
        .debug_bounds("ce-bracket-hook-open")
        .expect("开行底边横段应渲染");
    // 左缘 = 引导列（1·cw）+ gutter；右缘 ≈ 开列（5·cw）+ gutter。
    let x0 = gutter + 1.0 * cw;
    let x1 = gutter + 5.0 * cw;
    assert!(
        (open_hook.origin.x.as_f32() - x0).abs() < 1.0
            && (open_hook.origin.x.as_f32() + open_hook.size.width.as_f32() - x1).abs() < 1.0,
        "开行钩线左=引导列、右=开列：{open_hook:?}（期望 x0={x0} x1={x1}）"
    );
    assert!(
        (open_hook.size.width.as_f32() - 4.0 * cw).abs() < 1.5,
        "开行钩线宽 = 开列−引导列 = 4·cw：{open_hook:?}"
    );
    // y = 开行下沿 − 半像素（1 物理 px 厚，sf=2 → hairline=0.5 逻辑 px）。
    assert!(
        (open_hook.origin.y.as_f32() - (2.0 * pitch - hairline)).abs() < 1.5,
        "开行钩线应在开行下沿：{open_hook:?}（期望 {}）",
        2.0 * pitch - hairline
    );
    assert!(
        (open_hook.size.height.as_f32() - hairline).abs() < 0.5,
        "钩线厚 1 物理 px：{open_hook:?}"
    );
    // 闭行 `}` 独占、闭列 == 引导列 → 无闭行横段。
    assert!(
        cx.debug_bounds("ce-bracket-hook-close").is_none(),
        "闭列==引导列时不应画闭行横段"
    );
    // 竖线段跨度含开行、不含闭行（`}` 独占 → [open1, close3)）。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    assert!(
        segs.iter().any(|(x, y, h)| {
            (x / cw).round() as i64 == 1
                && (y / pitch).round() as i64 == 1
                && (h / pitch).round() as i64 == 2
        }),
        "if 竖线段应含开行、不含闭行 [1,3)：{segs:?}"
    );
}

/// 第 4 片：横向钩线—闭行独占 `}` → **顶边**横段 + 竖线段不含闭行。闭列（4）深于引导列
/// （2）：体内行 ` y();` 缩进 1（欠缩进）把 `guide_pair_column` 下拉到 min(开9,闭4,2)=2，
/// 闭列 > 引导列 → 触发闭行横段（VSCode endVisibleColumn > guide）；闭行 `    }` 行首独占
/// `}` → hasTextBeforeClosingBracket=false → 顶边 + 竖线不含闭行。
#[gpui::test]
fn bracket_hook_close_alone_top_edge(cx: &mut TestAppContext) {
    let text = "fn a() {\n    if x {\n y();\n    }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    set_caret_row_col(&host, cx, 2, 1); // 光标在 if 体内 → active = if（open1/close3）。
    let (cw, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let pitch = ((lh * 2.0 - 0.5).ceil()).max(1.0) / 2.0;
    let hairline = 1.0 / 2.0;

    let close_hook = cx
        .debug_bounds("ce-bracket-hook-close")
        .expect("闭行独占 `}` 应画顶边横段");
    // 左缘 = 引导列（2）+ gutter；右缘 = 闭列（4）+ gutter。
    let x0 = gutter + 2.0 * cw;
    let x1 = gutter + 4.0 * cw;
    assert!(
        (close_hook.origin.x.as_f32() - x0).abs() < 1.0
            && (close_hook.origin.x.as_f32() + close_hook.size.width.as_f32() - x1).abs() < 1.0,
        "闭行顶边钩线左=引导列、右=闭列：{close_hook:?}"
    );
    assert!(
        (close_hook.origin.y.as_f32() - 3.0 * pitch).abs() < 1.0,
        "闭行独占 `}}` 钩线画在闭行**上沿**：{close_hook:?}"
    );
    assert!(
        (close_hook.size.height.as_f32() - hairline).abs() < 0.5,
        "钩线厚 1 物理 px：{close_hook:?}"
    );
    // 竖线段 `}` 独占 → 不含闭行：[open1, close3)。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    assert!(
        segs.iter().any(|(x, y, h)| {
            (x / cw).round() as i64 == 2
                && (y / pitch).round() as i64 == 1
                && (h / pitch).round() as i64 == 2
        }),
        "闭行独占 `}}` → 竖线段不含闭行 [1,3)：{segs:?}"
    );
}

/// 第 4 片：横向钩线—闭行前有文本（`z(); }`）→ **底边**横段 + 竖线段**含闭行**
/// （VSCode `hasTextBeforeClosingBracket`=true → offset=1）。闭列（9）深于引导列（2）同 F2。
#[gpui::test]
fn bracket_hook_close_text_bottom_edge(cx: &mut TestAppContext) {
    let text = "fn a() {\n    if x {\n y();\n    z(); }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    set_caret_row_col(&host, cx, 2, 1); // 光标在 if 体内 → active = if（open1/close3）。
    let (cw, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let pitch = ((lh * 2.0 - 0.5).ceil()).max(1.0) / 2.0;
    let hairline = 1.0 / 2.0;

    let close_hook = cx
        .debug_bounds("ce-bracket-hook-close")
        .expect("闭行前有文本应画底边横段");
    let x0 = gutter + 2.0 * cw;
    let x1 = gutter + 9.0 * cw; // `    z(); }`：} 在字节列 9。
    assert!(
        (close_hook.origin.x.as_f32() - x0).abs() < 1.0
            && (close_hook.origin.x.as_f32() + close_hook.size.width.as_f32() - x1).abs() < 1.5,
        "闭行底边钩线左=引导列、右=闭列：{close_hook:?}"
    );
    assert!(
        (close_hook.origin.y.as_f32() - (4.0 * pitch - hairline)).abs() < 1.5,
        "闭行前有文本 → 钩线画在闭行**下沿**：{close_hook:?}"
    );
    // 竖线段闭行前有文本 → 含闭行：[open1, close3+1)。
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    assert!(
        segs.iter().any(|(x, y, h)| {
            (x / cw).round() as i64 == 2
                && (y / pitch).round() as i64 == 1
                && (h / pitch).round() as i64 == 3
        }),
        "闭行前有文本 → 竖线段含闭行 [1,4)：{segs:?}"
    );
}

/// 第 4 片（C3 让位）：`suppress` 表把「同 (行,列) 的缩进灰线」压掉；空表 → 行为与旧实现
/// 逐位一致（对照断言）。夹具 `fn a() {\n    x();\n}`：唯一缩进灰线在 (1, 0)。
#[gpui::test]
fn bracket_suppress_same_col_gray(cx: &mut TestAppContext) {
    let text = "fn a() {\n    x();\n}";
    let (host, cx) = open(cx, text);
    let (_, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let mut segs_of = |suppress: &[(usize, usize)]| {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_indent_guide_segments_flagged_suppressed(
                0, 0.0, lh, 1.0, 1200.0, 1000.0, None, suppress,
            )
        })
    };
    // 控制：无让位 → 缩进灰线段 (col0, 行1, 1 行, 非 active)。
    let plain = segs_of(&[]);
    assert_eq!(
        plain,
        vec![(0.0, 1.0 * pitch, 1.0 * pitch, false)],
        "空表 = 旧实现逐位一致：{plain:?}"
    );
    // 让位 (1,0) 恰好是 fn a 引导列 → 该灰线消失（bracket 竖线接管）。
    let suppressed = segs_of(&[(0, 0), (1, 0), (2, 0)]);
    assert!(
        suppressed.is_empty(),
        "括对引导列 (1,0) 灰线应被压掉：{suppressed:?}"
    );
}

/// 第 4 片（C3 让位）：`suppress_active_rows` 行保留灰线但**不点亮** active。夹具
/// `fn a() {\n    x();\n    y();\n}`（行 1/2 缩进 4 → 同一 col0 连续组）；active 组
/// [1,3) 整组点亮；让位表含行 2（`(2,4)` 非 col0 灰线位）→ 行 2 灰线保留但熄高亮。
#[gpui::test]
fn bracket_suppress_active_row_keeps_gray(cx: &mut TestAppContext) {
    let text = "fn a() {\n    x();\n    y();\n}";
    let (host, cx) = open(cx, text);
    let (_, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    let active = Some((0usize, 1usize, 3usize, 1usize)); // col0、组 [1,3)、光标行 1。
    let mut segs_of = |suppress: &[(usize, usize)]| {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_indent_guide_segments_flagged_suppressed(
                0, 0.0, lh, 1.0, 1200.0, 1000.0, active, suppress,
            )
        })
    };
    let plain = segs_of(&[]);
    assert_eq!(
        plain,
        vec![(0.0, 1.0 * pitch, 2.0 * pitch, true)],
        "无让位：col0 组 [1,3) 整段点亮：{plain:?}"
    );
    let segs = segs_of(&[(2, 4)]);
    assert_eq!(
        segs,
        vec![
            (0.0, 1.0 * pitch, 1.0 * pitch, true),
            (0.0, 2.0 * pitch, 1.0 * pitch, false),
        ],
        "行 2 在让位表 → 保留灰线但不点亮：{segs:?}"
    );
}

/// 第 4 片（C3 让位表）：`bracket_guide_suppress` 覆盖括对行 × 引导列（每对 open..=close 视
/// 行、列 = `guide_pair_column`）。夹具两层：fn a→col0 覆 0..=4、if b→col4 覆 1..=3。
#[gpui::test]
fn bracket_suppress_table_covers_pair_rows(cx: &mut TestAppContext) {
    let text = "fn a() {\n    if b {\n        x();\n    }\n}";
    let (host, cx) = open(cx, text);
    let (_, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let tbl = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_suppress(0, 1000.0, lh, config::layout::BracketGuidesMode::All)
    });
    for want in &[(0usize, 0usize), (1, 0), (1, 4), (2, 4), (3, 0), (4, 0)] {
        assert!(tbl.contains(want), "让位表应含 {want:?}: {tbl:?}");
    }
    assert!(!tbl.contains(&(5, 0)), "超出配对行范围不应有让位项: {tbl:?}");
}

/// 第 4 片（C3 让位 · 渲染路径封口）：overlay 的让位表压掉括对行的 **active 高亮**；对照组
/// 无让位时 active 组照常点亮。断言 `test_active_guide_group` 仍返回组（派生不受让位影响）。
#[gpui::test]
fn bracket_suppress_overlay_kills_active_hl(cx: &mut TestAppContext) {
    let text = "fn a() {\n    if x {\n        y();\n    }\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    settle(cx);
    set_caret_row(&host, cx, 2);
    let (_, lh, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let (group, suppress) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_guide_group(), ed.test_bracket_guide_suppress(
            0, 1000.0, lh, config::layout::BracketGuidesMode::All,
        ))
    });
    assert!(group.is_some(), "括对行上 active 组仍应派生（不受让位影响）");
    // 与 render `indentation_guide_overlay` 同式映射 active。
    let active = group.map(|(col, f, l_excl)| (col, f, l_excl, 2usize));
    let mut segs_of = |suppress: &[(usize, usize)]| {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.read(cx).test_indent_guide_segments_flagged_suppressed(
                0, 0.0, lh, 1.0, 2000.0, 4000.0, active, suppress,
            )
        })
    };
    // 对照组：无让位 → 组内整段点亮。
    let with_supp = segs_of(&suppress);
    assert!(
        with_supp.iter().all(|(_, _, _, hl)| !*hl),
        "让位表压掉括对行 active 高亮：{with_supp:?}"
    );
    let no_supp = segs_of(&[]);
    assert!(
        no_supp.iter().any(|(_, _, _, hl)| *hl),
        "无让位对照：active 组应点亮：{no_supp:?}"
    );
}

/// **用户真机对照表**（2026-11-14，zip 已验证 = `active_guide_group` / 块体模型）：夹具 7
/// 行，逐行放光标断言渲染 hl 段行集（0 基半开 `[体首, 体末+1)`）与块体真值逐行一致：
///   点 1（fn 开行）/ 5（if `}`，fn 严格含）/ 6（baz）/ 7（fn `}`）→ 2-6 = [1,6)（fn 体）；
///   点 2（if 开行）/ 3（foo）/ 4（bar）→ 3-4 = [2,4)（if 体）。
/// 走 `indentation_guide_segments_flagged`（与渲染 `indentation_guide_overlay` 同式派生
/// active：group → (col, 体首, 体末+1, 光标可视行)），hl 段换算回 `(行首, 行末+1)` 对照。
#[gpui::test]
fn active_highlight_matches_user_table(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if a == 1 {\n        foo();\n        bar();\n    }\n    baz();\n}";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let (_, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let pitch = ((lh - 0.5).ceil()).max(1.0);
    // (光标 0idx 行, 期望 hl 段行集 [体首, 体末+1) 半开)：
    let cases: &[(usize, (usize, usize))] = &[
        (0, (1, 6)), // 点 fn 开行 → ① fn 体
        (1, (2, 4)), // 点 if 开行 → ① if 体
        (2, (2, 4)), // 点 foo → ② if 体
        (3, (2, 4)), // 点 bar → ② if 体
        (4, (1, 6)), // 点 if `}` → ② fn 严格含 → fn 体
        (5, (1, 6)), // 点 baz → ② fn 体
        (6, (1, 6)), // 点 fn `}` → ③ fn 体
    ];
    for &(row, want) in cases {
        set_caret_row(&host, cx, row);
        let (flag_hl, group) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            let ed = ed.read(cx);
            let group = ed.test_active_guide_group();
            let active = group.map(|(col, f, l_excl)| (col, f, l_excl, row));
            let segs = ed.test_indent_guide_segments_flagged(
                0, 0.0, lh, 1.0, 2000.0, 4000.0, active,
            );
            let flag_hl: Vec<(usize, usize)> = segs
                .into_iter()
                .filter(|(_, _, _, hl)| *hl)
                .map(|(_, y, h, _)| {
                    ((y / pitch).round() as usize, ((y + h) / pitch).round() as usize)
                })
                .collect();
            (flag_hl, group)
        });
        assert_eq!(
            flag_hl.as_slice(),
            &[want],
            "行 {row}: 渲染 hl 段应 == 用户表 {want:?}（0 基半开）；实际 {flag_hl:?}"
        );
        let want_group: Vec<(usize, usize)> = group
            .map(|(_, f, l_excl)| vec![(f, l_excl)])
            .unwrap_or_default();
        assert_eq!(
            flag_hl, want_group,
            "行 {row}: 渲染 hl 段应 == active_guide_group 区间（两路径同规则）"
        );
    }
}

/// **块体模型 · guidefix2 真值**（2026-11-14 用户 3 夹具实测唯一真值）：`target/guidefix2.rs`
/// 双态夹具（real file），配对 impl(0,21,d0)、fn-render(1,20,d1)。关键修复：点 `div()`
/// （0idx8）与链式续行 `.id(...)`（0idx9，旧"缩进级"口径误作 lv3 子块）→ 均关联 fn-render
/// 体 [2,20) col4 = (4,2,20)；fn-render 开行（0idx1）/ lv2 注释行（0idx2）同归 fn-render 体；
/// impl 开行（0idx0）→ ① open==0 → impl 体 [1,21) col0 = (0,1,21)。
/// 闭行（1 基 21 fn-render `}`、22 impl `}`，均 0idx 20/21）：fn-render `}` 无 open==20、
/// fn-render 不严格含自己闭行 → ② impl 严格含 20 → impl 体 (0,1,21)；impl `}` ③ close==21
/// → impl 体 (0,1,21)——两条都归外层 impl 体。
#[gpui::test]
fn indent_guides_active_open_requires_block_opener(cx: &mut TestAppContext) {
    let text = guidefix2_fixture_text();
    let (host, cx) = open(cx, text);
    let cases: &[(usize, Option<(usize, usize, usize)>)] = &[
        (8, Some((4, 2, 20))),  // div() → ② 最内 fn-render 体 [2,20)
        (9, Some((4, 2, 20))),  // .id() 链式续行 → ② 最内 fn-render 体（关键修复）
        (2, Some((4, 2, 20))),  // lv2 注释行 → ② fn-render 体
        (1, Some((4, 2, 20))),  // fn render { → ① open==1 → fn-render 体
        (0, Some((0, 1, 21))),  // impl { → ① open==0 → impl 体 [1,21)
        (20, Some((0, 1, 21))), // fn render `}`（1基21）→ ② impl 严格含 20 → impl 体
        (21, Some((0, 1, 21))), // impl `}`（1基22，顶级）→ ③ close==21 → impl 体
    ];
    for &(row, want) in cases {
        set_caret_row(&host, cx, row);
        let group = cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_group());
        assert_eq!(
            group,
            want,
            "行 {row}（=1基{}）group 期望 {want:?}（块体模型：关联括对体）",
            row + 1
        );
    }
}

/// active 高亮**颜色**随「块体模型关联括对」（2026-11-14 用户实测唯一真值）：光标行关联括对
/// （`active_pair`：① 开行 ② 严格含 ③ 闭行，取 depth 最大）→ 该括对色 `palette[depth % 3]`；
/// 无关联括对 → 灰 `active_guide_color`。夹具 8 行（fn(open0,close6,d0) / if(open1,close4,
/// d1) + 尾行顶层代码）：
/// - r3（foo/bar 体）→ ② if → palette[1]；
/// - r5（baz，fn 内 if 外）→ ② fn → palette[0]；
/// - r0（fn 开行）→ ① fn → palette[0]；r6（fn `}` 顶层）→ ③ fn → palette[0]；
/// - r7（顶层 `let top = 1;`，无关联块）→ 灰 active_guide_color。
#[gpui::test]
fn active_highlight_color_follows_containing_pair(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if a == 1 {\n        foo();\n        bar();\n    }\n    baz();\n}\nlet top = 1;\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let (want_if, want_fn, gray) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (
            ed.test_bracket_guide_color(1, true), // palette[1%3] 全不透明 = if 括对 active 色
            ed.test_bracket_guide_color(0, true), // palette[0%3] 全不透明 = fn 括对 active 色
            ed.test_guide_colors().1,             // active_guide_color（VSCode 灰）
        )
    });
    // 光标在 if 体内 → ② 最内 if（depth1）→ if 色。
    set_caret_row(&host, cx, 3);
    let (ap, color) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_pair().map(|p| p.depth), ed.test_active_guide_highlight_color())
    });
    assert_eq!(ap, Some(1), "光标在 if 体 → 关联括对 = if（depth1）");
    assert_eq!(color, want_if, "if 体内 hl 色应随 if 括对色 palette[1]");
    // 光标在 baz（0idx5）：if 外但 fn 内 → fn 括对色。
    set_caret_row(&host, cx, 5);
    let (ap, color) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_pair().map(|p| p.depth), ed.test_active_guide_highlight_color())
    });
    assert_eq!(ap, Some(0), "光标在 baz → 关联括对 = fn（depth0，if 不含 baz）");
    assert_eq!(color, want_fn, "baz 行 hl 色随 fn 括对色 palette[0]");
    // fn 开行（r0）/ fn 闭行（r6，顶层 `}`）→ ①/③ fn → fn 色（不再灰）。
    set_caret_row(&host, cx, 0);
    let (ap, color) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_pair().map(|p| p.depth), ed.test_active_guide_highlight_color())
    });
    assert_eq!(ap, Some(0), "fn 开行 → ① fn");
    assert_eq!(color, want_fn, "fn 开行 hl 色随 fn 括对色 palette[0]");
    set_caret_row(&host, cx, 6);
    let (ap, color) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_pair().map(|p| p.depth), ed.test_active_guide_highlight_color())
    });
    assert_eq!(ap, Some(0), "fn `}}` 顶层 → ③ fn");
    assert_eq!(color, want_fn, "fn `}}` hl 色随 fn 括对色 palette[0]");
    // 无关联块（顶层代码行）→ 灰 active_guide_color。
    set_caret_row(&host, cx, 7);
    let (ap, color) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        (ed.test_active_pair(), ed.test_active_guide_highlight_color())
    });
    assert_eq!(ap, None, "顶层 let top 行 → 无关联括对");
    assert_eq!(color, gray, "无关联块 → hl 色应为灰 active_guide_color");
}

/// 缺省 Off（2026-11-14 用户真机口径）：括对彩色竖线层 `ce-bracket-guides` **不挂载**；
/// 钩线层 `ce-bracket-hooks` 恒挂（bracketPairsHorizontal='active'，仅严格含光标的
/// active 括对）——光标进 if 体 → if 开行底边钩线 1 根（闭列==引导列 → 无闭行钩线）。
/// All 模式（对比用，`BRACKET_GUIDES_MODE` 编译期常量翻转）：竖线层挂载与否仅由
/// `BRACKET_GUIDES_MODE != Off` 守卫——缺省 Off 的 None 已直接证明守卫在 Off 分支失效，
/// 故 All 的竖线层渲染存在性 = 守卫取真 + 段数据非空（段数据在此按 All 显式断言非空、
/// fn col0 + if col4 两根）；不必也无法在常量默认 Off 的测试二进制里直接 render 断言。
#[gpui::test]
fn bracket_rails_off_by_default_and_hooks_active_pair(cx: &mut TestAppContext) {
    let text = "fn main() {\n    if a == 1 {\n        foo();\n        bar();\n    }\n    baz();\n}";
    let (host, cx) = open(cx, text);
    assert!(
        cx.debug_bounds("ce-bracket-guides").is_none(),
        "缺省 Off：ce-bracket-guides 竖线层不应渲染"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hooks").is_some(),
        "钩线层恒挂（Off 也保留，容器在渲染树中）"
    );
    focus(&host, cx);
    set_caret_row_col(&host, cx, 3, 2); // 光标在 if 体 foo() → active = if（open1/close4）。
    settle(cx);
    assert!(
        cx.debug_bounds("ce-bracket-guides").is_none(),
        "光标进 if 体，竖线层仍不渲染（Off 只留钩线）"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hook-open").is_some(),
        "if 开行钩线应渲染（bracketPairsHorizontal='active' 保留）"
    );
    assert!(
        cx.debug_bounds("ce-bracket-hook-close").is_none(),
        "if 闭列==引导列（col4）→ 无闭行钩线（对照 bracket_hook_open_bottom_edge）"
    );
    // All 模式（对比）：段数据全括对产线——fn col0/depth0 + if col4/depth1 两根（见上注释）。
    let (cw, lh, _g) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let lh = lh.max(1.);
    let cw = cw.max(1.);
    let segs = cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.read(cx).test_bracket_guide_segments_flagged(
            0, 0.0, lh, 1.0, 1200.0, 1000.0, config::layout::BracketGuidesMode::All,
        )
    });
    assert_eq!(segs.len(), 2, "All 模式应全部括对产竖线：{segs:?}");
    let norm: Vec<(i64, usize)> = segs.iter().map(|(x, _, _, d, _)| ((x / cw).round() as i64, *d)).collect();
    assert!(norm.contains(&(0, 0)), "All：fn 括对段应在 col0/depth0：{norm:?}");
    assert!(norm.contains(&(4, 1)), "All：if 括对段应在 col4/depth1：{norm:?}");
}



// ---------------------------------------------------------------------------
// Sticky Scroll 祖先链（长文档阅读导航，2026-12-04；Monaco 直移植）
// ---------------------------------------------------------------------------

/// 纯函数判别式：祖先链 = 包含 top 的全部（start < top < end）块头，外层→内层、
/// 截断保留外层、跳过已闭/同 start/单行作用域。
#[test]
fn sticky_chain_selection_pure() {
    // 查询面 = 重建站点构建的 end 段树索引 + ancestor_chain（二者同段；此处本地建索引）。
    let anc = |headers: &[(usize, usize)], top: usize, cap: usize| {
        let (tree, size) = crate::view::CodeEditor::build_ancestor_index(headers);
        crate::view::CodeEditor::ancestor_chain(headers, &tree, size, top, cap)
    };
    // 同 start 去重后（重建站点已按 end 取大）的表形态。
    let headers = [(0, 6), (2, 5)];
    assert_eq!(anc(&headers, 0, 5), Vec::<usize>::new(), "顶部不在块内 → 不钉");
    assert_eq!(anc(&headers, 1, 5), vec![0], "外层块体 → 钉外层头");
    assert_eq!(anc(&headers, 3, 5), vec![0, 2], "内层块体 → 链外层→内层");
    assert_eq!(anc(&headers, 5, 5), vec![0], "(2,5) end==top 不入选 → 只钉外层");
    assert_eq!(anc(&headers, 6, 5), Vec::<usize>::new(), "全部已闭 → 不钉");
    assert_eq!(anc(&[], 3, 5), Vec::<usize>::new(), "空表 → 不钉");

    // 截断：保留外层、去掉更深层（Monaco 逐条外层先加、到上限 break）。
    let deep = [(0, 100), (10, 90), (20, 80), (30, 70), (40, 60), (50, 55)];
    assert_eq!(anc(&deep, 52, 2), vec![0, 10], "cap=2 → 只留最外 2 层");
    assert_eq!(
        anc(&deep, 52, 5),
        vec![0, 10, 20, 30, 40],
        "cap=5 → 留外层 5、丢最内层 50"
    );

    // top 恰为某块头行 → 该块不钉（start==top 不入选），但外层祖先仍钉。
    assert_eq!(anc(&deep, 20, 5), vec![0, 10], "top==20 → 20 不钉，外层 0/10 钉");

    // 相邻同 start（异常输入兜底，生产已去重）：只取一份、含 top 的一份生效。
    assert_eq!(anc(&[(0, 3), (0, 10)], 2, 5), vec![0], "同 start 只出一枚");
    // 判别式·撤实现：改成「任取 start<top」会在已闭块区误钉 → 红。
    assert_eq!(anc(&[(0, 100), (50, 60)], 70, 5), vec![0], "(50,60) 已闭 → 只钉 (0,100)");
}

/// Sticky 长块头行横向窗口化：块头行 >100KB（Extreme）时走 `long_line_window` 只
/// 裁剪可视宽子串 + 样式平移，不得把整行送进 `StyledText` 整形；钉头仍正常挂载。
#[gpui::test]
fn sticky_chain_long_header_is_windowed(cx: &mut TestAppContext) {
    let long_header = format!("fn a() {{ // {}", "x".repeat(100_000));
    let mut lines = vec![
        long_header,
        "    let y = 1;".to_string(),
        "    let z = 2;".to_string(),
        "}".to_string(),
    ];
    for i in 0..30 {
        lines.push(format!("trailing {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_px(2.0 * lh)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0],
        "滚入长块头体 → 钉住块头行 0"
    );
    assert!(
        cx.debug_bounds("ce-sticky-row-0").is_some(),
        "长块头行应正常渲染钉头"
    );
    assert!(
        cx.debug_bounds("ce-sticky-row-text").is_some(),
        "长块头文本区应渲染"
    );
}

/// Sticky 祖先链集成：滚进 3 层嵌套块 → 链 [struct, fn, if]（外层→内层）、
/// `sticky_px` = 链长 × 行高、内容叠层贴链底、量程增 `sticky_px`；点击各层分别跳回；
/// 滚到底/顶不钉。
#[gpui::test]
fn sticky_chain_nested_pin_and_geometry(cx: &mut TestAppContext) {
    // struct(0) → fn mid(3) → if(5)，体在 6；闭 7/9/10；尾部纯文本（无块）。
    let mut lines = vec![
        "struct Outer {".to_string(),
        "    let a0;".to_string(),
        "    let a1;".to_string(),
        "    fn mid() {".to_string(),
        "        let b0;".to_string(),
        "        if cond {".to_string(),
        "            let c0;".to_string(),
        "        }".to_string(),
        "        let b1;".to_string(),
        "    }".to_string(),
        "}".to_string(),
    ];
    for i in 0..30 {
        lines.push(format!("trailing {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 顶部（行 0）：不在任何块内 → 不钉、不占高。
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        Vec::<usize>::new(),
        "文档顶部不在块内 → 不钉"
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_sticky_px()), 0.);
    let max_no_sticky = cx.update(|_, cx| ed.read(cx).list_max_offset());

    // 滚进 if 体（视口顶行 = 6）：链 = [0(struct), 3(fn mid), 5(if)]。
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1);
    let target = 6.0 * lh;
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_px(target)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0, 3, 5],
        "3 层嵌套 → 祖先链 外层→内层"
    );
    // 链长 × 行高 = 钉头占高；几何三处一致（内容叠层贴链底、量程增 sticky_px）。
    let sticky_px = cx.update(|_, cx| ed.read(cx).test_sticky_px());
    assert!((sticky_px - 3.0 * lh).abs() < 1.0, "钉头占高 = 链长×行高（{sticky_px} vs {}）", 3.0 * lh);
    assert!(cx.debug_bounds("ce-sticky").is_some(), "钉头容器应渲染");
    assert!(cx.debug_bounds("ce-sticky-row-0").is_some(), "外层行应渲染");
    assert!(cx.debug_bounds("ce-sticky-row-1").is_some(), "中层行应渲染");
    assert!(cx.debug_bounds("ce-sticky-row-2").is_some(), "内层行应渲染");
    let content_top = cx
        .debug_bounds("ce-sticky-content")
        .expect("内容叠层应渲染")
        .origin
        .y
        .as_f32();
    let sticky_bottom = cx
        .debug_bounds("ce-sticky")
        .expect("钉头应渲染")
        .bottom()
        .as_f32();
    assert!(
        (content_top - sticky_bottom).abs() < 1.0,
        "内容叠层顶应贴链底（content_top={content_top} sticky_bottom={sticky_bottom}）"
    );
    let max_sticky = cx.update(|_, cx| ed.read(cx).list_max_offset());
    assert!(
        (max_sticky - max_no_sticky - sticky_px).abs() < 2.0,
        "钉头占高计入量程（{max_no_sticky} → {max_sticky}，sticky_px={sticky_px}）"
    );

    // 点击内层（chain[2]=if@5）→ 跳到 if 行；链缩为 [0,3]（if 成为顶行不再钉）。
    click_element(cx, "ce-sticky-row-2");
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).viewport_top_line()),
        5,
        "点击内层应跳到 if 块头行"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0, 3],
        "跳到 if 行 → 链缩为 struct+fn"
    );

    // 点击中层（chain[1]=fn@3）→ 跳到 fn 行；链缩为 [0]。
    click_element(cx, "ce-sticky-row-1");
    settle(cx);
    assert_eq!(cx.update(|_, cx| ed.read(cx).viewport_top_line()), 3);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0],
        "跳到 fn 行 → 只钉 struct"
    );

    // 点击外层（chain[0]=struct@0）→ 回到顶；不钉。
    click_element(cx, "ce-sticky-row-0");
    settle(cx);
    assert_eq!(cx.update(|_, cx| ed.read(cx).viewport_top_line()), 0);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        Vec::<usize>::new(),
        "回到顶 → 不钉"
    );

    // 滚到底（越过全部块闭 + 尾部纯文本）→ 不钉、不占高。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_bottom()));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        Vec::<usize>::new(),
        "底部无块 → 不钉"
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_sticky_px()), 0.);
}

/// Sticky 截断：嵌套深度超过上限（`STICKY_SCROLL_MAX_LINES=5` vs 视口 25%）→
/// 链保留外层、去掉更深层（Monaco 同口径）。
#[gpui::test]
fn sticky_chain_truncates_deep_nesting(cx: &mut TestAppContext) {
    // 8 层嵌套 fn……：头 0..7、体 8、闭 9..16、尾部。
    let mut lines = Vec::new();
    for d in 0..8 {
        lines.push(format!("{}fn a{d}() {{", "    ".repeat(d)));
    }
    lines.push(format!("{}body();", "    ".repeat(8)));
    for d in (0..8).rev() {
        lines.push(format!("{}}}", "    ".repeat(d)));
    }
    for i in 0..20 {
        lines.push(format!("trailing {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 进最深层（体行 8）。
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1);
    let target = 8.0 * lh;
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_px(target)));
    settle(cx);
    let chain = cx.update(|_, cx| ed.read(cx).test_sticky_chain());
    assert_eq!(chain.len(), 5, "链长 ≤ 上限 5（视口 25% 行数 ≥ 5）");
    assert_eq!(
        chain,
        vec![0, 1, 2, 3, 4],
        "保留外层 5、去掉更深层（内层 5/6/7 不钉）"
    );
    let lh2 = cx.update(|_, cx| ed.read(cx).test_metrics().1);
    let sticky_px = cx.update(|_, cx| ed.read(cx).test_sticky_px());
    assert!((sticky_px - 5.0 * lh2).abs() < 1.0, "钉头占高 = 链长×行高（{sticky_px}）");
}

/// Sticky 关场景：无块头纯文本（无 `{}`、无缩进）滚动 → 恒不钉、恒不占高。
#[gpui::test]
fn sticky_noop_on_brace_free_text(cx: &mut TestAppContext) {
    let lines: Vec<String> = (0..80).map(|i| format!("plain line {i}")).collect();
    let (host, cx) = open(cx, &lines.join("\n"));
    cx.simulate_resize(size(px(900.), px(600.)));
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    assert!(cx.update(|_, cx| ed.read(cx).test_sticky_headers().is_empty()));
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_bottom()));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        Vec::<usize>::new(),
        "无块头文档滚动不钉"
    );
    assert_eq!(cx.update(|_, cx| ed.read(cx).test_sticky_px()), 0.);
    assert!(cx.debug_bounds("ce-sticky").is_none(), "无钉头元素");
}

/// 编辑区代码标题吸顶（Sticky Scroll）**运行时开关**判别式（撤 `self.sticky_scroll`
/// 检查或撤 `set_sticky_scroll` → 红）：默认种子 = 开（既有 sticky 集成测试仍绿）；
/// 滚进嵌套块体 → 默认钉（链非空、`sticky_px`>0）；`set_sticky_scroll(false)` → 同一
/// 滚动态下链空 / 占高归 0；再 `set_sticky_scroll(true)` → 恢复钉。等价于查看菜单
/// 「代码标题吸顶」开关切到编辑器后的渲染效果。
#[gpui::test]
fn sticky_scroll_off_clears_chain_and_back(cx: &mut TestAppContext) {
    // struct(0) → fn mid(3) → if(5)，体在 6；闭 7/9/10；尾部纯文本（无块）。
    let mut lines = vec![
        "struct Outer {".to_string(),
        "    let a0;".to_string(),
        "    let a1;".to_string(),
        "    fn mid() {".to_string(),
        "        let b0;".to_string(),
        "        if cond {".to_string(),
        "            let c0;".to_string(),
        "        }".to_string(),
        "        let b1;".to_string(),
        "    }".to_string(),
        "}".to_string(),
    ];
    for i in 0..30 {
        lines.push(format!("trailing {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    settle(cx);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 滚进 if 体（视口顶行 = 6）：默认种子 = 开 → 钉 3 层祖先链 + 占高 > 0。
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1);
    let target = 6.0 * lh;
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_scroll_to_px(target)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0, 3, 5],
        "默认 sticky 开 → 3 层祖先链"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_sticky_px()) > 0.,
        "默认开 → 钉头占高 > 0"
    );
    // 运行时关闭 → 同一滚动态下链空 / 占高归 0（判别式：撤 `self.sticky_scroll` 检查
    // 或撤 setter → 红）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_sticky_scroll(false)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        Vec::<usize>::new(),
        "set_sticky_scroll(false) → 链空"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_px()),
        0.,
        "set_sticky_scroll(false) → 钉头占高归 0"
    );
    // 再开 → 恢复钉（判别式：setter 无效果 = 开不回 → 红）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.set_sticky_scroll(true)));
    settle(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0, 3, 5],
        "set_sticky_scroll(true) → 恢复 3 层链"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_sticky_px()) > 0.,
        "set_sticky_scroll(true) → 钉头占高恢复 > 0"
    );
}

/// 判别式（大档行宽统计「抽样占位 → 后台 apply 校正」，2026-12-04）：大于
/// `LINE_STATS_FULL_MAX_LINES` 行的文档经 `set_text` 时主线程**只做抽样占位**
/// （`stats_pending` 立即 true、`max_line_units` 是采样估计——最长行压在非采样格
/// 上保证估计 ≠ 真值可判别），走真实补全入口（render 钩子同款的
/// `ensure_stats_completed`，此处直接驱动以规避测试执行器对 render 帧内 spawn 的
/// 轮询器材性——见 `test_scan_sync_land`）后台 `compute_line_stats` → `apply_stats`
/// （「已编辑」守卫）后值校正为精确（最新行宽 = 文件真实最宽行）。撤销 apply
/// （删 `ensure_stats_completed` 里的 `ed.apply_stats`）→ `stats_pending` 恒 true、
/// `max_line_units` 恒为采样估计 → 本测试红（判别式）。
#[gpui::test]
fn buffer_line_stats_placeholder_then_background_completed(cx: &mut TestAppContext) {
    use crate::CodeEditor;
    let stride = crate::buffer::LINE_SAMPLE_STRIDE; // 256
    let rows = crate::buffer::LINE_STATS_FULL_MAX_LINES + 1; // 刚过阈值（>200k）
    let long_row = stride - 1; // 非采样格行号 → 采样必漏它，占位估计 ≠ 真值
    let long_line = "X".repeat(1234); // 宽 1234 格（真值）
    let mut lines: Vec<String> = (0..rows).map(|_| "a".to_string()).collect();
    lines[long_row] = long_line.clone();
    let text = lines.join("\n");
    let true_max_units = 1234usize;

    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 置档（尚未有任何 render 帧 → 后台补全未触发）：占位态 + 采样估计。
    cx.update(|_, cx| ed.update(cx, |ed, _| ed.set_text(&text)));
    assert!(
        cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()),
        "大档 set_text 后应立即处于抽样占位态（stats_pending=true）"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "大档 set_text 后形状应为 O(1) 近似态（is_estimated=true）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        0,
        "set_text 不得同步/提前 spawn 后台补全"
    );
    // 占位估计（×1.2 放大采样）应 ≠ 真值（最长行在非采样格，1234 远大于采样行宽）。
    let sampled = cx.update(|_, cx| ed.read(cx).test_buffer_max_line_units());
    assert!(
        sampled < true_max_units,
        "采样漏掉非采样格超长行 → 占位估计应小于真值（sampled={sampled} true={true_max_units}）"
    );

    // 走真实补全入口（render 钩子同款方法；直接驱动规避测试执行器对 render 帧内
    // spawn 的轮询器材性），后台 compute_line_stats → apply_stats（未编辑守卫通过）。
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
    cx.run_until_parked();

    assert!(
        !cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()),
        "后台 apply 后应退出占位态（撤 apply → 此处红）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_buffer_max_line_units()),
        true_max_units,
        "后台 apply 后 max_line_units 应校正为真实最宽行（撤 apply → 此处红）"
    );
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "后台 apply 后近似形状标记应清除（is_estimated=false）"
    );
    let expected_shape = cx.update(|_, cx| {
        let ed = ed.read(cx);
        crate::line_stats::DocumentShape::from_rope(ed.buffer_text())
    });
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).document_shape().clone()),
        expected_shape,
        "后台补全后 DocumentShape 应精确等于 DocumentShape::from_rope"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        1,
        "后台补全只应 spawn 一次"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).text_string()).len(),
        text.len(),
        "占位/校正流程不得改动文档内容"
    );

    // 后续渲染（render 钩子对已补全缓冲应无操作）不得破坏已校正的值，也不得
    // 重复 spawn 后台循环。
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_buffer_max_line_units()),
        true_max_units,
        "已补全后 render 不得回退占位/错值"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        1,
        "补全后重复 ensure/render 不得再 spawn 后台循环"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).document_shape().clone()),
        expected_shape,
        "重复 ensure/render 不得破坏已 heal 的精确形状"
    );
}

/// 仅有 estimated 形状（无 stats_pending）也触发后台单趟 heal：小文档注入 O(1) 近似
/// `DocumentShape` 走真实 `ensure_stats_completed`，验证条件为
/// `stats_pending() || shape().is_estimated()`、heal 后 exact 且无重复后台循环。
#[gpui::test]
fn estimated_shape_without_stats_pending_heals_in_background(cx: &mut TestAppContext) {
    use crate::line_stats::DocumentShape;
    let text = (0..40)
        .map(|i| {
            if i % 9 == 0 {
                format!("row {i} {}", "z".repeat(200 + i))
            } else {
                format!("row {i} short")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let rope = ropey::Rope::from_str(&text);
    let (mx, hist) = crate::buffer::compute_line_stats(&rope);
    let estimated = DocumentShape::estimate_for_parts(rope.lines_len(), mx);
    assert!(estimated.is_estimated());
    assert_ne!(estimated, DocumentShape::from_rope(&rope));

    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            ed.set_rope_with_stats_with_shape(rope.clone(), mx, hist, estimated);
        });
    });
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_buffer_stats_pending()),
        "该路径 stats 精确（stats_pending=false）"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "形状仍为近似态（应触发后台 heal）"
    );

    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
    cx.run_until_parked();
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "形状近似态应经后台同趟扫描 heal 为精确"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).document_shape().clone()),
        DocumentShape::from_rope(&rope),
        "heal 后形状应精确等于 DocumentShape::from_rope"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        1,
        "shape-only heal 应只 spawn 一次"
    );
    // 再次调用/渲染不得重复 spawn（both flags false + attempted 置位）。
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        1,
        "heal 后不得重复后台循环"
    );
}

/// 回归（review finding）：后台统计补全在途时用户编辑 → apply 守卫拒绝后必须复位
/// `stats_completion_attempted`，后续 render/ensure 以新快照重试并把近似形状 heal 为精确
/// （否则近似形状永久停留、不再重试）。
#[gpui::test]
fn estimated_shape_retries_after_edit_during_inflight_stats_completion(
    cx: &mut TestAppContext,
) {
    use crate::line_stats::DocumentShape;
    let text = (0..40)
        .map(|i| {
            if i % 7 == 0 {
                format!("row {i} {}", "y".repeat(120 + i))
            } else {
                format!("row {i} short")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let rope = ropey::Rope::from_str(&text);
    let (mx, hist) = crate::buffer::compute_line_stats(&rope);
    let estimated = DocumentShape::estimate_for_parts(rope.lines_len(), mx);
    assert!(estimated.is_estimated());

    cx.update(crate::test_support::bind_local_keymaps);
    let (host, cx) = cx.add_window_view(|_, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            ed.set_rope_with_stats_with_shape(rope.clone(), mx, hist, estimated);
        });
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "注入后形状应为近似态"
    );

    // 启动在途扫描（快照 = 编辑前文本），随后立即编辑（推进 version）→ 旧快照 apply 必被守卫拒绝。
    cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| ed.insert_text("Z", cx));
    });
    cx.run_until_parked();
    assert!(
        cx.update(|_, cx| ed.read(cx).text_string()).starts_with('Z'),
        "编辑应已落盘"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()) >= 1,
        "首次在途扫描应已 spawn"
    );

    // 若本次 pump 尚未自动驱动 render 重试 → 直接走补全入口（与 render 同款）以新快照重试。
    if cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()) {
        cx.update(|_, cx| ed.update(cx, |ed, cx| ed.ensure_stats_completed(cx)));
        cx.run_until_parked();
    }
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_buffer_shape_estimated()),
        "守卫拒绝后复位 attempted → 重试应把近似形状 heal 为精确（撤复位即恒近似 → 红）"
    );
    let expected_shape = cx.update(|_, cx| {
        let ed_r = ed.read(cx);
        DocumentShape::from_rope(ed_r.buffer_text())
    });
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).document_shape().clone()),
        expected_shape,
        "重试后形状应精确等于当前（已编辑）文本的 DocumentShape"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_stats_completion_spawns()),
        2,
        "应恰好重试一次（旧快照拒绝 + 新快照成功）"
    );
}

// ---------------------------------------------------------------------------
// Long/Extreme 行几何（不整行 shape / 不物化整行；RowCumWidths + 局部窗口）
// ---------------------------------------------------------------------------

/// 测试参照：直接走 `window.text_system().shape_line` 整行整形（仅测试小/中档长行用）。
fn shape_full_line_reference(
    window: &mut Window,
    mono: &gpui::SharedString,
    font_size: gpui::Pixels,
    text: &str,
) -> gpui::ShapedLine {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(mono.clone()),
        color: gpui::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(gpui::SharedString::from(text), font_size, &[run], None)
}

/// 混合长行夹具（ASCII + Tab + CJK + emoji + 组合符）：按重复次数产出确定字节长。
fn mixed_long_line(pattern_repeats: usize) -> String {
    let mut line = "a\tb中文😀e\u{301}xyz ".repeat(pattern_repeats);
    line.push_str("END");
    line
}

/// 测试用 PlatformTextSystem：在 NoopTextSystem 的等宽字形口径上补 Windows
/// DirectWrite fork 的 `\t` 行内展开语义（tab 无 glyph、零 advance，按
/// tab_size=4 × 空格宽重排 glyph.x / 扩展行宽 / 填充 TabStop 盒）。
/// 默认测试的 NoopTextSystem 把 `\t` 当普通 1 格字符，无法复现裁剪窗口重置制表位。
struct TabExpandingTextSystem {
    inner: gpui::NoopTextSystem,
}

impl TabExpandingTextSystem {
    fn new() -> Self {
        Self {
            inner: gpui::NoopTextSystem::new(),
        }
    }
}

impl gpui::PlatformTextSystem for TabExpandingTextSystem {
    fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui::Result<()> {
        self.inner.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        self.inner.all_font_names()
    }

    fn font_id(&self, descriptor: &gpui::Font) -> gpui::Result<gpui::FontId> {
        self.inner.font_id(descriptor)
    }

    fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
        self.inner.font_metrics(font_id)
    }

    fn typographic_bounds(
        &self,
        font_id: gpui::FontId,
        glyph_id: gpui::GlyphId,
    ) -> gpui::Result<gpui::Bounds<f32>> {
        self.inner.typographic_bounds(font_id, glyph_id)
    }

    fn advance(
        &self,
        font_id: gpui::FontId,
        glyph_id: gpui::GlyphId,
    ) -> gpui::Result<gpui::Size<f32>> {
        self.inner.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
        self.inner.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(
        &self,
        params: &gpui::RenderGlyphParams,
    ) -> gpui::Result<gpui::Bounds<gpui::DevicePixels>> {
        self.inner.glyph_raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &gpui::RenderGlyphParams,
        raster_bounds: gpui::Bounds<gpui::DevicePixels>,
    ) -> gpui::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
        self.inner.rasterize_glyph(params, raster_bounds)
    }

    fn recommended_rendering_mode(
        &self,
        font_id: gpui::FontId,
        font_size: gpui::Pixels,
    ) -> gpui::TextRenderingMode {
        self.inner.recommended_rendering_mode(font_id, font_size)
    }

    fn layout_line(
        &self,
        text: &str,
        font_size: gpui::Pixels,
        _runs: &[gpui::FontRun],
    ) -> gpui::LineLayout {
        let id0 = gpui::FontId(0);
        let metrics = self.inner.font_metrics(id0);
        let em_width = font_size.as_f32()
            * self
                .inner
                .advance(id0, self.inner.glyph_for_char(id0, 'm').unwrap())
                .unwrap()
                .width
            / metrics.units_per_em as f32;
        let mut glyphs: Vec<gpui::ShapedGlyph> = Vec::new();
        let mut tabs: Vec<usize> = Vec::new();
        let mut position = 0.0f32;
        for (ix, ch) in text.char_indices() {
            if ch == '\t' {
                tabs.push(ix);
                continue;
            }
            let Some(glyph) = self.inner.glyph_for_char(id0, ch) else {
                position += em_width;
                continue;
            };
            glyphs.push(gpui::ShapedGlyph {
                id: glyph,
                position: gpui::point(gpui::px(position), gpui::px(0.)),
                index: ix,
                is_emoji: glyph.0 == 2,
            });
            if glyph.0 == 2 {
                position += em_width * 2.0;
            } else {
                position += em_width;
            }
        }
        let orig_width = position;
        let mut total_push = 0.0f32;
        let mut pushes: Vec<f32> = Vec::with_capacity(tabs.len());
        let mut tab_stops: Vec<gpui::TabStop> = Vec::with_capacity(tabs.len());
        let tab_advance = 4.0 * em_width;
        if !tabs.is_empty() && tab_advance > 0.0 {
            for &tab_byte in &tabs {
                let base = match glyphs.iter().find(|g| g.index > tab_byte) {
                    Some(g) => g.position.x.as_f32() + total_push,
                    None => orig_width + total_push,
                };
                let next_stop = (base / tab_advance).ceil() * tab_advance;
                let mut push = next_stop - base;
                if push <= 1e-3 {
                    push = tab_advance;
                }
                total_push += push;
                pushes.push(push);
                tab_stops.push(gpui::TabStop {
                    index: tab_byte,
                    start: gpui::px(base),
                    end: gpui::px(base + push),
                });
            }
            let mut ti = 0usize;
            let mut acc = 0.0f32;
            for g in glyphs.iter_mut() {
                while ti < tabs.len() && tabs[ti] < g.index {
                    acc += pushes[ti];
                    ti += 1;
                }
                if acc != 0.0 {
                    g.position.x = gpui::px(g.position.x.as_f32() + acc);
                }
            }
        }
        let width = orig_width + total_push;
        let runs = if glyphs.is_empty() {
            Vec::new()
        } else {
            vec![gpui::ShapedRun {
                font_id: gpui::FontId(0),
                glyphs,
            }]
        };
        gpui::LineLayout {
            font_size,
            width: gpui::px(width),
            ascent: font_size * (metrics.ascent / metrics.units_per_em as f32),
            descent: font_size * (metrics.descent / metrics.units_per_em as f32),
            runs,
            len: text.len(),
            tab_stops,
        }
    }
}

/// Long 行（>4KiB 混合 ASCII/CJK/emoji/tab/组合符）几何与整行 `shape_line` 逐位等价：
/// - `row_x_for_byte` 在所有字符边界与整行 reference `x_for_index` 严格相等（同 oracle）；
/// - `row_closest_index_for_x` / `offset_at_point` 在多处边界与窗口位置与整行
///   `closest_index_for_x` 返回同一字节；`x<=0 → 0`、越过行宽 → 行字节长；
/// - byte_col==0 快路径不建宽索引；全流程不请求整行 `row_layout`。
#[gpui::test]
fn long_line_geometry_matches_full_shape_reference(cx: &mut TestAppContext) {
    let line = mixed_long_line(350);
    assert!(
        line.len() > 4096 && line.len() <= 16384,
        "夹具应为 Long 行（实际 {} B）",
        line.len()
    );
    let (host, cx) = open(cx, &line);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    assert!(cw > 0. && lh > 0., "度量应就绪（cw={cw} lh={lh}）");
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0),
        0,
        "初始渲染（无横滚/光标 byte 0 快路径）不应建宽索引"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_row_layout_requests()),
        0,
        "初始渲染不得对 Long 行请求整行 row_layout"
    );

    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shaped = shape_full_line_reference(window, &mono, font_size, &line);

        // byte_col == 0 快路径：直接 0，不建宽索引。
        let stats0 = ed.test_row_width_cache_stats();
        assert_eq!(ed.test_row_x_for_byte(window, 0, 0), Some(0.0));
        assert_eq!(
            ed.test_row_width_cache_stats(),
            stats0,
            "byte_col==0 不应触发宽索引构建"
        );

        // 所有字符边界（含 CJK/emoji/tab/组合符后的字节偏移）逐位相等。
        for (byte_idx, ch) in line.char_indices() {
            let expected = shaped.x_for_index(byte_idx).as_f32();
            let got = ed
                .test_row_x_for_byte(window, 0, byte_idx)
                .unwrap_or_else(|| panic!("row_x_for_byte 缺失 byte={byte_idx}"));
            assert_eq!(
                got, expected,
                "byte {byte_idx} ({ch:?}) 的 x 应与整行 shaping 一致"
            );
        }
        let end = line.len();
        let end_x = shaped.x_for_index(end).as_f32();
        assert_eq!(
            ed.test_row_x_for_byte(window, 0, end),
            Some(end_x),
            "行尾 x 应等于整行总宽"
        );
        assert_eq!(
            ed.test_row_x_for_byte(window, 0, end),
            Some(shaped.width().as_f32()),
            "行尾 x 应等于 shaped.width()"
        );
        // 多字节字符内部字节 → 向下对齐到所在字符起点（x_at_byte 语义）。
        let emoji_start = line.find('😀').expect("夹具含 emoji");
        let floor_x = shaped.x_for_index(emoji_start).as_f32();
        assert_eq!(
            ed.test_row_x_for_byte(window, 0, emoji_start + 1),
            Some(floor_x),
            "字符内部字节应向下对齐字符起点"
        );

        // 多处字符边界 + 半格偏移：closest / offset_at_point 与整行 reference 同字节。
        let mut probes: Vec<usize> = line
            .char_indices()
            .map(|(i, _)| i)
            .step_by(13)
            .collect();
        probes.extend([0, 1, 2, line.len()]);
        probes.sort_unstable();
        probes.dedup();
        let click_y = lh * 0.5;
        for byte_idx in probes {
            let bx = shaped.x_for_index(byte_idx).as_f32();
            for dx in [0.0f32, cw * 0.25, -cw * 0.25] {
                let probe_x = (bx + dx).max(0.0);
                let expected = shaped.closest_index_for_x(px(probe_x));
                let got = ed
                    .test_row_closest_index_for_x(window, 0, probe_x)
                    .unwrap_or_else(|| panic!("closest 缺失 x={probe_x}"));
                assert_eq!(
                    got, expected,
                    "closest_index_for_x 不一致 byte={byte_idx} x={probe_x:.3}"
                );
                let off = ed.test_offset_at_point(window, gutter + probe_x, click_y);
                assert_eq!(
                    off, expected,
                    "offset_at_point 不一致 byte={byte_idx} x={probe_x:.3}"
                );
            }
        }
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, 0.0),
            Some(0),
            "x<=0 → 行首"
        );
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, -10.0),
            Some(0),
            "x<0 → 行首"
        );
        let beyond = shaped.width().as_f32() + cw * 10.0;
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, beyond),
            Some(end),
            "x 越过行宽 → 行字节长"
        );
        assert_eq!(
            ed.test_offset_at_point(window, gutter + beyond, click_y),
            end,
            "越过行宽的点击 → 行尾"
        );
        assert_eq!(
            ed.test_row_width_cache_stats(),
            stats0,
            "预算内前缀扫描不应构建整行宽索引"
        );
        assert_eq!(
            ed.test_long_row_layout_requests(),
            0,
            "Long 行几何不得请求整行 row_layout"
        );
    });
}

/// Extreme 行（>16KiB）：远/深窗口几何与整行 reference 同字节；`hscroll > 0` 的
/// `offset_at_point`（深滚点击）走前缀宽索引定位窗口，结果与整行 reference 一致。
#[gpui::test]
fn extreme_long_line_geometry_and_hscroll_offset_use_width_index(cx: &mut TestAppContext) {
    let line = mixed_long_line(1000); // ~21KB > 16384 B Extreme
    assert!(
        line.len() > 16384,
        "夹具应为 Extreme 行（实际 {} B）",
        line.len()
    );
    let (host, cx) = open(cx, &line);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    assert!(cw > 0. && lh > 0.);
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));

    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shaped = shape_full_line_reference(window, &mono, font_size, &line);
        let stats0 = ed.test_row_width_cache_stats();
        assert_eq!(ed.test_row_x_for_byte(window, 0, 0), Some(0.0));
        assert_eq!(ed.test_row_closest_index_for_x(window, 0, 0.0), Some(0));
        assert_eq!(
            ed.test_row_width_cache_stats(),
            stats0,
            "Extreme 行 x=0 快路径不应建宽索引"
        );

        let mut probes: Vec<usize> = line
            .char_indices()
            .map(|(i, _)| i)
            .step_by(137)
            .collect();
        probes.extend([0, 1, 3, line.len()]);
        probes.sort_unstable();
        probes.dedup();
        for byte_idx in probes {
            let expected_x = shaped.x_for_index(byte_idx).as_f32();
            assert_eq!(
                ed.test_row_x_for_byte(window, 0, byte_idx),
                Some(expected_x),
                "Extreme byte={byte_idx} x 应与整行 reference 一致"
            );
            let probe_x = expected_x
                + if byte_idx % 2 == 0 {
                    0.0
                } else {
                    cw * 0.2
                };
            let expected = shaped.closest_index_for_x(px(probe_x));
            assert_eq!(
                ed.test_row_closest_index_for_x(window, 0, probe_x),
                Some(expected),
                "Extreme closest 不一致 byte={byte_idx} x={probe_x:.3}"
            );
            assert_eq!(
                ed.test_offset_at_point(window, gutter + probe_x, lh * 0.5),
                expected,
                "Extreme offset_at_point 不一致 byte={byte_idx} x={probe_x:.3}"
            );
        }
        let end = line.len();
        let beyond = shaped.width().as_f32() + cw * 5.0;
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, beyond),
            Some(end),
            "Extreme 越过行宽 → 行字节长"
        );
        assert_eq!(
            ed.test_row_width_cache_stats().0,
            0,
            "20KB Extreme 夹具在预算内扫描不应构建整行宽索引"
        );
        assert_eq!(
            ed.test_long_row_layout_requests(),
            0,
            "Extreme 行几何不得请求整行 row_layout"
        );
    });

    // hscroll > 0：点击文本区左侧 → x_text = local − gutter + hscroll（深滚行内坐标）。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(600));
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "应已横向滚动（hscroll={hscroll}）");
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shaped = shape_full_line_reference(window, &mono, font_size, &line);
        let x_text = hscroll + cw * 15.0;
        let expected = shaped.closest_index_for_x(px(x_text));
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, x_text),
            Some(expected),
            "hscroll>0 的行内 x 命中应与整行 reference 一致（x_text={x_text:.2}）"
        );
        let local_x = gutter + (x_text - hscroll);
        assert_eq!(
            ed.test_offset_at_point(window, local_x, lh * 0.5),
            expected,
            "hscroll>0 的 offset_at_point 应补偿横滚并命中同一字节"
        );
        assert_eq!(
            ed.test_long_row_layout_requests(),
            0,
            "hscroll>0 深滚点击仍不得请求整行 row_layout"
        );
    });
}

/// 260k 行：byte_col==0 光标/命中快路径返回 0 且不建宽索引；靠行首的浅点击只扫
/// 前缀窗口（x_left==0）落同一字节、不整行 shape；全程不请求整行 row_layout。
#[gpui::test]
fn long_line_260k_zero_byte_and_shallow_click_stay_windowed(cx: &mut TestAppContext) {
    let line = "x".repeat(260_000);
    let (host, cx) = open(cx, &line);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    assert!(cw > 0. && lh > 0.);
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));

    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let stats0 = ed.test_row_width_cache_stats();
        assert_eq!(
            ed.test_row_x_for_byte(window, 0, 0),
            Some(0.0),
            "260k 行 byte 0 光标 x 应为 0"
        );
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, 0.0),
            Some(0),
            "260k 行 x=0 命中应快返行首"
        );
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, -5.0),
            Some(0),
            "260k 行 x<0 命中应快返行首"
        );
        assert_eq!(
            ed.test_offset_at_point(window, gutter, lh * 0.5),
            0,
            "260k 行行首点击应落 offset 0"
        );
        assert_eq!(
            ed.test_row_width_cache_stats(),
            stats0,
            "260k 行 x=0/行首点击不应建整行宽索引"
        );

        // 行首附近浅点击：用前 64 字参照形状（与生产局部窗口同一 oracle）取 byte 10 的 x。
        let prefix = "x".repeat(64);
        let prefix_shape = shape_full_line_reference(window, &mono, font_size, &prefix);
        let x10 = prefix_shape.x_for_index(10).as_f32();
        let probe_x = x10 + cw * 0.4;
        assert_eq!(
            ed.test_row_closest_index_for_x(window, 0, probe_x),
            Some(10),
            "260k 行浅点击应落 byte 10（局部窗口扫描，非整行）"
        );
        assert_eq!(
            ed.test_offset_at_point(window, gutter + probe_x, lh * 0.5),
            10,
            "260k 行浅点击 offset 应为 10"
        );
        assert_eq!(
            ed.test_row_width_cache_stats(),
            stats0,
            "x_left==0 浅点击路径不应构建整行宽索引"
        );
        assert_eq!(
            ed.test_long_row_layout_requests(),
            0,
            "260k 行几何不得请求整行 row_layout"
        );
    });
}

/// HIGH 回归（review finding）：单行超过稠密宽索引上限（2 MiB）时，打开渲染 + 浅列
/// caret/点击必须走有界前缀扫描（不建整行索引、不分配 ~8B/字节、不整行扫描）：
/// - 渲染/几何查询前后 `RowWidthCache` 构建次数与缓存字节恒 0；
/// - `row_x_for_byte(100)` / `row_closest_index_for_x(100*cw)` 与同字形小前缀参照精确一致；
/// - 超扫描预算（>64 KiB）且超上限时返回 None（调用方走 O(1)/O(log) 兜底），不建索引。
#[gpui::test]
fn long_line_over_cap_uses_bounded_scan_without_dense_width_index(
    cx: &mut TestAppContext,
) {
    let line_len = crate::view::LONG_LINE_WIDTH_INDEX_MAX_LINE_BYTES + 1024;
    let big = "a".repeat(line_len);
    let text = format!("{big}\nshort second line");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    // 首帧真实绘制后：不得因打开/渲染构建整行稠密索引。
    draw_frame(cx);
    cx.update(|_, cx| {
        let ed_r = ed.read(cx);
        assert_eq!(
            ed_r.test_row_width_cache_stats().0,
            0,
            "超上限行长打开/渲染不得构建稠密宽索引"
        );
        assert_eq!(
            ed_r.test_row_width_cache_bytes(),
            0,
            "打开/渲染后宽索引缓存字节应为 0"
        );
    });

    let (cw, _lh, _gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    assert!(cw > 0., "度量应就绪（cw={cw}）");
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));

    cx.update(|window, cx| {
        let ed_r = ed.read(cx);
        // 同字形 ASCII 小前缀参照（避免对 2MB 行整行 shape）。
        let prefix = "a".repeat(256);
        let reference = shape_full_line_reference(window, &mono, font_size, &prefix);
        let expected_x100 = reference.x_for_index(100).as_f32();
        let got_x100 = ed_r
            .test_row_x_for_byte(window, 0, 100)
            .expect("超上限行浅列 row_x_for_byte 应可用（有界扫描）");
        assert_eq!(
            got_x100, expected_x100,
            "超上限行 byte 100 的前缀扫描 x 应从小前缀参照精确一致"
        );

        let probe_x = cw * 100.0;
        let expected_col = reference.closest_index_for_x(px(probe_x));
        let got_col = ed_r
            .test_row_closest_index_for_x(window, 0, probe_x)
            .expect("超上限行浅列 closest 应可用（有界扫描）");
        assert_eq!(
            got_col, expected_col,
            "超上限行 100 列点击应与小前缀参照命中同一字节"
        );
        assert!(
            (got_col as isize - 100).abs() <= 1,
            "ASCII 100 列点击应约落 byte 100（实得 {got_col}）"
        );

        // 超扫描预算字节列/深 x：不得回退构建稠密索引；返回 None 由调用方走 O(1)/O(log) 兜底。
        let over_budget = crate::view::LONG_LINE_DIRECT_SCAN_BUDGET_BYTES + 1;
        assert_eq!(
            ed_r.test_row_x_for_byte(window, 0, over_budget),
            None,
            "超上限且超扫描预算的 byte 列不得构建索引，应返回 None"
        );
        assert_eq!(
            ed_r.test_row_closest_index_for_x(
                window,
                0,
                cw * (over_budget as f32 + 100.0),
            ),
            None,
            "超上限且超扫描预算的点击不得构建索引，应返回 None"
        );
        assert_eq!(
            ed_r.test_row_width_cache_stats().0,
            0,
            "所有查询后构建次数仍应为 0"
        );
        assert_eq!(
            ed_r.test_row_width_cache_bytes(),
            0,
            "所有查询后宽索引缓存字节仍应为 0"
        );
    });

    // 再绘制一帧确认光标/渲染路径也不触发稠密索引物化。
    draw_frame(cx);
    cx.update(|_, cx| {
        let ed_r = ed.read(cx);
        assert_eq!(ed_r.test_row_width_cache_stats().0, 0);
        assert_eq!(ed_r.test_row_width_cache_bytes(), 0);
    });
    cx.update(|window, cx| {
        let ed_r = ed.read(cx);
        // 第二行短行仍可正常几何（不受上限门影响）。
        assert_eq!(ed_r.test_row_x_for_byte(window, 1, 0), Some(0.0));
        assert!(ed_r.test_row_x_for_byte(window, 1, 5).is_some());
    });
}

/// 混合长行（长 ASCII 段 + Tab + CJK + emoji + 零宽空格/组合符）：生产宽索引
/// `row_x_for_byte`（持久字形前进宽缓存 + ASCII 局部快表）在每个字符边界都与整行
/// `shape_line` 的 `x_for_index` 逐位相等；浅横滚（未建整行索引，走有界前缀扫描）
/// 的窗口左偏移也与整行真实布局一致。
#[gpui::test]
fn long_line_mixed_ascii_tab_cjk_emoji_zero_width_matches_reference(
    cx: &mut TestAppContext,
) {
    let mut line = String::new();
    for i in 0..300 {
        line.push_str("const x = 0123456789abcdef;\t中😀\u{200b}e\u{301} ");
        if i % 17 == 0 {
            line.push('\u{301}');
        }
    }
    line.push_str("TAIL");
    assert!(line.len() > 4096, "应为 Long 行（实际 {} B）", line.len());
    let (host, cx) = open(cx, &line);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (cw, _lh, _gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));

    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shaped = shape_full_line_reference(window, &mono, font_size, &line);
        for (byte_idx, ch) in line.char_indices() {
            let expected = shaped.x_for_index(byte_idx).as_f32();
            let got = ed
                .test_row_x_for_byte(window, 0, byte_idx)
                .unwrap_or_else(|| panic!("row_x_for_byte 缺失 byte={byte_idx}"));
            assert_eq!(
                got, expected,
                "混合长行 byte={byte_idx} ({ch:?}) 的 x 应与整行 shaping 逐位一致"
            );
        }
        assert_eq!(
            ed.test_row_x_for_byte(window, 0, line.len()),
            Some(shaped.width().as_f32()),
            "行尾 x 应等于整行总宽"
        );
    });

    // 浅横滚（100 格 > 过扫余量、< 建索引阈值）：不建整行索引，窗口扫描路径的左偏移
    // 仍必须等于整行 shape 在窗口起点处的真实前缀宽。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(100));
    });
    settle(cx);
    let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
    assert!(hscroll > 0., "应已横向滚动（hscroll={hscroll}）");
    let (bytes, offset_px) = cx
        .update(|window, cx| ed.read(cx).test_row_window_slice(window, 0))
        .expect("混合长行应触发横向窗口化");
    assert!(
        line.is_char_boundary(bytes.start) && line.is_char_boundary(bytes.end),
        "窗口端点应落 UTF-8 字符边界"
    );
    let expected_offset = cx.update(|window, _cx| {
        let shaped = shape_full_line_reference(window, &mono, font_size, &line);
        shaped.x_for_index(bytes.start).as_f32()
    });
    assert!(
        (offset_px - expected_offset).abs() < 0.001,
        "浅横滚窗口左偏移应与整行真实布局一致（offset={offset_px} expected={expected_offset}，cw={cw}）"
    );
}

/// MEDIUM 回归：>4096B 长行横向裁剪窗口含 `\t` 时，DirectWrite 会把裁剪子串内的
/// 制表位当从 0 重新展开，渲染/命中几何丢失行绝对 Tab 相位。夹具
/// `"a"*33 + "\t" + "X"*5000`（浅滚，扫描窗口路径）与 `"a"*300 + "\t" + ...`
/// （深滚，RowCumWidths 快道），hscroll 使裁剪窗口包含 Tab：
/// - 生产渲染裁剪（`test_row_render_crop` + 真实 `shape_line`）在 Tab 起点/后一字节/
///   窗口尾的 x 与累计宽均与整行 reference 一致；
/// - `row_closest_index_for_x` / `offset_at_point` 在 Tab 间隙内与整行 reference 同字节；
/// - `row_x_for_byte` ↔ 反向命中在 Tab 前后 round-trip 一致。
#[gpui::test]
fn long_line_cropped_window_with_tab_preserves_line_absolute_tab_stops(
    _cx: &mut TestAppContext,
) {
    // 用带 DirectWrite 同款 `\t` 展开的测试文本系统建独立 App 上下文（默认
    // NoopTextSystem 把 Tab 当 1 格普通字符，测不出裁剪窗口重置制表位）。
    let mut test_cx = TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        Some("long_line_cropped_window_with_tab_preserves_line_absolute_tab_stops"),
        std::sync::Arc::new(TabExpandingTextSystem::new()),
    );
    // 长行累计宽 ~4 万 px：f32 累加顺序（RowCumWidths 中段加 push vs DirectWrite
    // 行尾加 total_push）可有 ~0.01px 舍入差，容差取 0.1px（远小于一格）。
    const TOL: f32 = 0.1;
    let cases = [
        (format!("{}\t{}", "a".repeat(33), "X".repeat(5000)), 63usize),
        (format!("{}\t{}", "a".repeat(300), "X".repeat(5000)), 330usize),
    ];
    for (line, hscroll_cols) in cases {
        assert!(
            line.len() > 4096,
            "夹具应为 Long 行（实际 {} B）",
            line.len()
        );
        let tab_byte = line.find('\t').expect("夹具含 Tab");
        let after_tab = tab_byte + 1;
        let (host, cx) = open(&mut test_cx, &line);
        let ed = cx.update(|_, cx| host.read(cx).ed.clone());
        let (cw, lh, gutter) = cx.update(|_, cx| ed.read(cx).test_metrics());
        assert!(cw > 0. && lh > 0., "度量应就绪");
        let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
        let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));
        cx.update(|_, cx| {
            ed.update(cx, |e, _| e.test_set_hscroll(hscroll_cols));
        });
        settle(cx);
        let hscroll = cx.update(|_, cx| ed.read(cx).test_hscroll_px());
        assert!(hscroll > 0., "应已横向滚动");

        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            let ed_r = ed.read(cx);
            let reference = shape_full_line_reference(window, &mono, font_size, &line);
            let total = ed_r
                .test_row_total_width(window, 0)
                .expect("Long 行总宽应可用");
            assert!(
                (total - reference.width().as_f32()).abs() < TOL,
                "行总宽应等于整行 reference（total={total} ref={}）",
                reference.width().as_f32()
            );

            // 1) 渲染实际裁剪窗口含 Tab，经真实 shape_line 后各关键字节 x/累计宽与整行一致。
            let (crop_bytes, offset_px) = ed_r
                .test_row_render_crop(window, 0)
                .expect("长行应触发横向窗口化");
            assert!(
                crop_bytes.start < tab_byte && tab_byte < crop_bytes.end,
                "裁剪窗口应包含 Tab（crop={crop_bytes:?} tab={tab_byte} hscroll={hscroll}）"
            );
            let crop_shaped =
                shape_full_line_reference(window, &mono, font_size, &line[crop_bytes.clone()]);
            for abs_byte in [tab_byte, after_tab, crop_bytes.end] {
                let rel = abs_byte - crop_bytes.start;
                let got = offset_px + crop_shaped.x_for_index(rel).as_f32();
                let expected = reference.x_for_index(abs_byte).as_f32();
                assert!(
                    (got - expected).abs() < TOL,
                    "渲染裁剪几何应与行绝对制表位一致：abs_byte={abs_byte} got={got} expected={expected} (crop={crop_bytes:?} offset={offset_px})"
                );
            }
            let crop_end_x = offset_px + crop_shaped.width().as_f32();
            let expected_end = reference.x_for_index(crop_bytes.end).as_f32();
            assert!(
                (crop_end_x - expected_end).abs() < TOL,
                "裁剪累计宽应等于整行在窗口尾的 x：got={crop_end_x} expected={expected_end}"
            );

            // 2) 命中 Tab 间隙/后缘与整行 reference 同字节。
            let tab_start_x = reference.x_for_index(tab_byte).as_f32();
            let tab_end_x = reference.x_for_index(after_tab).as_f32();
            let span = tab_end_x - tab_start_x;
            let probes = [
                tab_start_x,
                tab_start_x + span * 0.25,
                tab_start_x + span * 0.5,
                tab_start_x + span * 0.75,
                tab_end_x - cw * 0.25,
                tab_end_x,
                tab_end_x + cw * 0.25,
            ];
            for probe_x in probes {
                let expected = reference.closest_index_for_x(px(probe_x));
                let got = ed_r
                    .test_row_closest_index_for_x(window, 0, probe_x)
                    .expect("closest_index_for_x 应可用");
                assert_eq!(
                    got, expected,
                    "命中应与整行一致 probe_x={probe_x:.3} hscroll={hscroll} crop={crop_bytes:?}"
                );
                let local_x = gutter + probe_x - hscroll;
                assert_eq!(
                    ed_r.test_offset_at_point(window, local_x, lh * 0.5),
                    expected,
                    "offset_at_point 应与整行一致 probe_x={probe_x:.3}"
                );
            }

            // 3) row_x_for_byte ↔ 反向命中 near Tab round-trip 与整行 reference 一致。
            for abs_byte in [tab_byte, after_tab, after_tab + 1] {
                let x = ed_r
                    .test_row_x_for_byte(window, 0, abs_byte)
                    .expect("row_x_for_byte 应可用");
                let expected_x = reference.x_for_index(abs_byte).as_f32();
                assert!(
                    (x - expected_x).abs() < TOL,
                    "row_x_for_byte({abs_byte}) 应与整行一致 got={x} expected={expected_x}"
                );
                let back = ed_r
                    .test_row_closest_index_for_x(window, 0, x)
                    .expect("反向命中应可用");
                let expected_back = reference.closest_index_for_x(px(expected_x));
                assert_eq!(
                    back, expected_back,
                    "反向命中应与整行一致 abs_byte={abs_byte} x={x:.3}"
                );
                assert_eq!(
                    back, abs_byte,
                    "Tab 附近 byte={abs_byte} 的 x↔命中应 round-trip 回同一字节"
                );
            }
            assert_eq!(
                ed_r.test_long_row_layout_requests(),
                0,
                "Long 行几何/渲染不得请求整行 row_layout"
            );
        });
    }
}

/// 持久字形前进宽缓存：同一 (TextSystem, mono, font_size) 下第二次为同字符内容建宽
/// 索引不得再调用 `TextSystem::layout_width`；字体/字号变化必须换键重算（无陈旧命中）。
#[gpui::test]
fn long_line_advance_cache_reuses_across_builds_and_invalidates_by_font_size(
    cx: &mut TestAppContext,
) {
    let line = mixed_long_line(350);
    let text = format!("{line}\n{line}");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let old_font_size = cx.update(|_, cx| ed.read(cx).font_size_px());
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());

    // 清空持久表与计数（隔离 open/settle 期间浅窗口扫描的预热）。
    crate::view::test_reset_advance_cache();
    let builds0 = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        assert!(ed.test_row_total_width(window, 0).is_some());
    });
    let (calls1, hits1) = crate::view::test_advance_cache_stats();
    let builds1 = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert!(builds1 > builds0, "首行应建宽索引");
    assert!(
        calls1 > 0,
        "清空缓存后首行构建应实际调用 layout_width（calls={calls1}）"
    );

    // 第二行内容相同、LineKey 不同：RowWidthCache 必重建，但字形前进宽应全命中持久表。
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        assert!(ed.test_row_total_width(window, 1).is_some());
    });
    let (calls2, hits2) = crate::view::test_advance_cache_stats();
    let builds2 = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert!(builds2 > builds1, "第二行应建宽索引（不同 LineKey）");
    assert_eq!(
        calls2, calls1,
        "相同字符第二次建索引应复用持久字形前进宽表，不再调用 layout_width（calls {calls1} -> {calls2}）"
    );
    assert!(
        hits2 > hits1,
        "第二次构建应命中持久表（hits {hits1} -> {hits2}）"
    );

    // 字号变化：新字号 key 不命中旧表，必须重新取宽且结果贴合新字号整行 reference。
    let calls_before_font_change = calls2;
    cx.update(|_, cx| {
        ed.update(cx, |e, cx| {
            e.set_font_override(Some(old_font_size + 4.0));
            cx.notify();
        });
    });
    settle(cx);
    let (calls_after_font_change, _) = crate::view::test_advance_cache_stats();
    assert!(
        calls_after_font_change > calls_before_font_change,
        "字号变化后新 key 应触发 layout_width 重算（calls {calls_before_font_change} -> {calls_after_font_change}）"
    );
    let new_font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));
    assert_ne!(new_font_size, px(old_font_size), "字号 override 应生效");
    cx.update(|window, cx| {
        let ed = host.read(cx).ed.clone();
        let ed = ed.read(cx);
        let shaped = shape_full_line_reference(window, &mono, new_font_size, &line);
        for byte_idx in [10usize, 1, line.len() / 3, line.len()] {
            let byte_idx = line.floor_char_boundary(byte_idx);
            let expected = shaped.x_for_index(byte_idx).as_f32();
            let got = ed
                .test_row_x_for_byte(window, 0, byte_idx)
                .expect("字号变化后 row_x_for_byte 应可用");
            assert_eq!(
                got, expected,
                "新字号 byte={byte_idx} 的 x 应与新字号整行 shaping 一致（不得命中旧字号缓存）"
            );
        }
    });
}

/// 浅横滚不建整行宽索引：小幅横移承载帧不物化 `RowWidthCache`；越过阈值后的深横滚
/// 正常建索引并跨帧复用（回浅横滚仍保留已缓存索引，不重复构建）。
#[gpui::test]
fn shallow_hscroll_skips_width_index_build_until_threshold(cx: &mut TestAppContext) {
    let line = "a中\t😀xyz ".repeat(2500);
    assert!(line.len() > 4096, "夹具应为 Long 行（实际 {} B）", line.len());
    let (host, cx) = open(cx, &line);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let draw = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    };
    let builds0 = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert_eq!(builds0, 0, "初始（未横滚）不应建宽索引");

    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(8));
    });
    draw(cx);
    draw(cx);
    let builds_shallow = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert_eq!(
        builds_shallow, builds0,
        "浅横滚（8 格 < 阈值）不应同步构建整行宽索引（{builds0} -> {builds_shallow}）"
    );

    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(600));
    });
    draw(cx);
    let builds_deep = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert!(
        builds_deep > builds_shallow,
        "深横滚（600 格 > 阈值）应构建宽索引（{builds_shallow} -> {builds_deep}）"
    );

    // 回浅横滚：已缓存索引继续复用，不得清掉重建。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_hscroll(8));
    });
    draw(cx);
    draw(cx);
    let builds_back = cx.update(|_, cx| ed.read(cx).test_row_width_cache_stats().0);
    assert_eq!(
        builds_back, builds_deep,
        "已缓存宽索引回到浅横滚仍应复用（{builds_deep} -> {builds_back}）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_row_layout_requests()),
        0,
        "横滚渲染不得请求整行 row_layout"
    );
}

/// Long 行 caret x / 折叠指示器 x 走 `RowCumWidths`：与整行 shape 的 `x_for_index` /
/// `width` 精确相等，且不请求整行 `row_layout`。
#[gpui::test]
fn long_line_caret_and_fold_marker_x_use_width_index(cx: &mut TestAppContext) {
    let long = mixed_long_line(350);
    assert!(long.len() > 4096);
    let text = format!("{long}\nsecond");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let mono = cx.update(|_, cx| ed.read(cx).test_mono_font());
    let font_size = px(cx.update(|_, cx| ed.read(cx).font_size_px()));
    // 选一个深处字符边界（不使用整行 String 以外内存；测试夹具可整行持有）。
    let caret_byte = long
        .char_indices()
        .map(|(i, _)| i)
        .nth(2500)
        .expect("第 2500 个字符");
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_caret_to(caret_byte));
    });

    let (caret_x, expected_caret_x) = cx.update(|window, cx| {
        let ed_entity = host.read(cx).ed.clone();
        let carets = ed_entity.update(cx, |ed, _| ed.test_build_rows_carets(window, 0, 0));
        let shaped = shape_full_line_reference(window, &mono, font_size, &long);
        (carets[0], shaped.x_for_index(caret_byte).as_f32())
    });
    assert_eq!(
        caret_x,
        Some(expected_caret_x),
        "Long 行 caret x 应与整行 shaping x_for_index 精确相等（byte={caret_byte}）"
    );

    // 折叠 Long 首行 [0,2)：折叠指示器 x = 行总真实宽。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_set_fold(0, 2));
    });
    let (folded_x, expected_fold_x) = cx.update(|window, cx| {
        let ed_entity = host.read(cx).ed.clone();
        let folded = ed_entity.update(cx, |ed, _| ed.test_build_rows_folded(window, 0, 0));
        let shaped = shape_full_line_reference(window, &mono, font_size, &long);
        (folded[0], shaped.width().as_f32())
    });
    assert_eq!(
        folded_x,
        Some(expected_fold_x),
        "Long 行折叠指示器 x 应等于整行 shaping 总宽"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_row_layout_requests()),
        0,
        "caret/folded 路径不得请求整行 row_layout"
    );
}

// ---------------------------------------------------------------------------
// Sticky 钉头样式缓存（稳定滚动帧零主高亮器/md 缓存改动、零样式 churn）
// ---------------------------------------------------------------------------

/// 大块头（行 0 `fn root() {`，体 600 行，闭 `}`）滚到行 500：祖先链 [0]。
/// 连续两帧稳定渲染：第二帧主高亮器 reparse/parse、StyleLineStore 转换、RowCache
/// 条目、Sticky 缓存 miss 均不增长（仅命中增加）；Sticky 行样式与正文行样式逐位一致。
#[gpui::test]
fn sticky_chain_styles_cached_no_churn_syntax(cx: &mut TestAppContext) {
    let mut lines = vec!["fn root() {".to_string()];
    for i in 0..600 {
        lines.push(format!("    let v{i}: u32 = {i}; // c{i}"));
    }
    lines.push("}".to_string());
    for i in 0..20 {
        lines.push(format!("tail {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    // 预热行 500 附近窗口：避免主高亮器分片补色在测量窗口内推进（隔离 Sticky 变量）。
    // 恢复预算分片补色 32 行/64KiB 每帧：预热窗口 [430,660] 覆盖滚动后整窗
    // [~446,~608]，保证测量帧走缓存命中而非仍在逐帧 fill 推进。
    cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            let _ = e.test_build_rows_snapshot(window, 430, 660);
        });
    });
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1).max(1.);
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_scroll_to_px(500.0 * lh));
    });
    settle(cx);
    // 一帧真实绘制：滚动后渲染（Sticky 缓存可能已由 settle 填充/命中）。
    // 分片补色 32 行/64KiB 每帧：若滚动后高亮缓存仍跨出预热窗且分片推进中，先泵到
    // 解析计数稳定（补色收口/静止）再立稳定帧基线——否则「稳定帧」会恰好是下一片
    // fill（+32 行 parse）造成假 churn。
    let mut last_parse = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
    let mut stable_draws = 0usize;
    for _ in 0..80 {
        draw_frame(cx);
        let now = cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count());
        if now == last_parse {
            stable_draws += 1;
            if stable_draws >= 2 {
                break;
            }
        } else {
            stable_draws = 0;
            last_parse = now;
        }
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0],
        "滚入块体行 500 → 祖先链应钉行 0"
    );
    let sticky0 = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(0)));
    assert!(
        !sticky0.is_empty(),
        "语法钉头行应有语法/括号样式段: {sticky0:?}"
    );
    let measure = |cx: &mut VisualTestContext,
                   ed: &Entity<CodeEditor>|
     -> (usize, usize, usize, (usize, usize), (usize, usize, usize)) {
        cx.update(|_, cx| {
            let e = ed.read(cx);
            let st = e.test_style_store_stats();
            (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                st.1,
                e.test_row_cache(),
                e.test_sticky_hl_cache_stats(),
            )
        })
    };
    let (rep0, parse0, conv0, rc0, sticky_stats0) = measure(cx, &ed);

    // 第二帧：同窗口稳定渲染，不得有任何重解析/转换/缓存 miss churn。
    draw_frame(cx);
    let (rep1, parse1, conv1, rc1, sticky_stats1) = measure(cx, &ed);
    assert_eq!(rep1, rep0, "稳定帧不得触发主高亮器整段重解析（{rep0}→{rep1}）");
    assert_eq!(
        parse1, parse0,
        "稳定帧不得触发主高亮器 syntect 解析（{parse0}→{parse1}）"
    );
    assert_eq!(conv1, conv0, "稳定帧不得新增样式转换（{conv0}→{conv1}）");
    assert_eq!(
        rc1.1, rc0.1,
        "稳定帧不得新增 RowCache 条目（{}→{}）",
        rc0.1, rc1.1
    );
    assert!(rc1.0 > rc0.0, "稳定帧应继续命中 RowCache（复用）");
    assert_eq!(
        sticky_stats1.1, sticky_stats0.1,
        "稳定帧 Sticky 缓存不得 miss/reparse（miss {}→{}）",
        sticky_stats0.1, sticky_stats1.1
    );
    assert!(
        sticky_stats1.0 > sticky_stats0.0,
        "稳定帧 Sticky 缓存应命中（hits {}→{}）",
        sticky_stats0.0, sticky_stats1.0
    );
    let sticky1 = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(0)));
    assert_eq!(sticky0, sticky1, "Sticky 钉头视觉样式跨帧稳定");
    // 与正文该行最终样式同口径（语法 + 括号覆色）。
    let main0 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_line_styles(window, 0))
    });
    assert_eq!(sticky1, main0, "Sticky 行样式应与正文行 0 样式逐位一致");
}

/// markdown 大块头滚动到行 500 的 Sticky 稳定两帧：主 Markdown 滤镜 epoch、样式转换、
/// RowCache 条目、Sticky miss 不得 churn；钉头样式与正文一致（且不 clobber 主 md 缓存）。
#[gpui::test]
fn sticky_chain_markdown_styles_cached_no_churn(cx: &mut TestAppContext) {
    let mut lines = vec!["# fn root() {".to_string()];
    for i in 0..600 {
        lines.push(format!("line {i} **bold {i}** `code {i}`"));
    }
    lines.push("}".to_string());
    for i in 0..20 {
        lines.push(format!("after {i}"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    cx.simulate_resize(size(px(900.), px(600.)));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("markdown")));
    });
    settle(cx);
    let lh = cx.update(|_, cx| ed.read(cx).test_metrics().1).max(1.);
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_scroll_to_px(500.0 * lh));
    });
    draw_frame(cx);
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_sticky_chain()),
        vec![0],
        "markdown 滚入块体行 500 → 祖先链应钉行 0"
    );
    let sticky0 = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(0)));
    assert!(
        !sticky0.is_empty(),
        "markdown 钉头行应有 WYSIWYG 样式段: {sticky0:?}"
    );
    let measure = |cx: &mut VisualTestContext,
                   ed: &Entity<CodeEditor>|
     -> (u64, usize, (usize, usize), (usize, usize, usize)) {
        cx.update(|_, cx| {
            let e = ed.read(cx);
            let st = e.test_style_store_stats();
            (
                e.test_md_style_epoch(),
                st.1,
                e.test_row_cache(),
                e.test_sticky_hl_cache_stats(),
            )
        })
    };
    let (epoch0, conv0, rc0, sticky_stats0) = measure(cx, &ed);
    draw_frame(cx);
    let (epoch1, conv1, rc1, sticky_stats1) = measure(cx, &ed);
    assert_eq!(
        epoch1, epoch0,
        "稳定帧不得推进主 Markdown 滤镜 epoch（{epoch0}→{epoch1}）"
    );
    assert_eq!(conv1, conv0, "稳定帧不得新增样式转换（{conv0}→{conv1}）");
    assert_eq!(
        rc1.1, rc0.1,
        "稳定帧不得新增 RowCache 条目（{}→{}）",
        rc0.1, rc1.1
    );
    assert_eq!(
        sticky_stats1.1, sticky_stats0.1,
        "稳定帧 Sticky 缓存不得 miss/reparse（miss {}→{}）",
        sticky_stats0.1, sticky_stats1.1
    );
    assert!(
        sticky_stats1.0 > sticky_stats0.0,
        "稳定帧 Sticky 缓存应命中（hits {}→{}）",
        sticky_stats0.0, sticky_stats1.0
    );
    let sticky1 = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(0)));
    assert_eq!(sticky0, sticky1, "markdown Sticky 钉头样式跨帧稳定");
    let main0 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_line_styles(window, 0))
    });
    assert_eq!(sticky1, main0, "markdown Sticky 行样式应与正文行 0 一致");
}

/// Markdown 逐行样式修订：同一 buffer 窗口滚一行（重叠 N−1 行）→ 主 md 滤镜重扫并
/// 推进 epoch，但重叠行按 per-line runs 哈希修订复用 `StyleLineStore`/`RowCache`，
/// 仅新进行转换/物化；样式输出不变。
#[gpui::test]
fn markdown_scroll_one_line_reuses_style_store(cx: &mut TestAppContext) {
    let mut lines = vec!["# Heading".to_string()];
    for i in 1..80 {
        lines.push(format!("line {i} **bold {i}** `code {i}`"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("markdown")));
    });
    let snap0 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 0, 30))
    });
    let (hits0, conv0, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let (rc_hits0, rc_entries0) = cx.update(|_, cx| ed.read(cx).test_row_cache());
    let epoch0 = cx.update(|_, cx| ed.read(cx).test_md_style_epoch());

    // 窗口整体下移一行（滚动一行）：行 1..=30 重叠，仅行 31 新进。
    let snap1 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 1, 31))
    });
    let (hits1, conv1, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let (rc_hits1, rc_entries1) = cx.update(|_, cx| ed.read(cx).test_row_cache());
    let epoch1 = cx.update(|_, cx| ed.read(cx).test_md_style_epoch());
    assert!(
        epoch1 > epoch0,
        "滚动一行触发 md 窗口重扫（判别式：确实发生了 rescan/epoch 推进）"
    );
    assert!(
        conv1 - conv0 <= 2,
        "重叠行应复用样式（仅新行转换；conversion {conv0}→{conv1}）"
    );
    assert!(
        hits1 > hits0,
        "重叠行应命中 StyleLineStore（hits {hits0}→{hits1}）"
    );
    assert!(
        rc_hits1 - rc_hits0 >= 29,
        "重叠行应命中 RowCache（hits {rc_hits0}→{rc_hits1}）"
    );
    assert!(
        rc_entries1 <= rc_entries0 + 2,
        "RowCache 应只新增新进行（entries {rc_entries0}→{rc_entries1}）"
    );
    // 重叠行（行 1..=30）文本与样式逐位一致。
    for i in 0..30 {
        assert_eq!(
            snap1[i], snap0[i + 1],
            "滚动一行后重叠行 {} 文本/样式应逐位不变",
            i + 1
        );
    }
    // 新进行也有样式（非空占位）。
    assert!(
        !snap1[30].1.is_empty(),
        "新进行 31 应正常解析出 markdown 样式"
    );
}

/// 延后分片补色受回看/整窗重锚字节预算门控（用无语法路径驱动：预算判定与 Highlighter
/// `full_reparse` 门控同源、与语言无关，且避开 debug syntect 解析巨型行的慢路径）：
/// A) 回看行全为 Long（4.2KB×16）时，回看被有界截断（≤半预算 = 7 行）并计入字节预算
///    → 首步行数从 32 行降为 30 行（旧路径不把回看计入预算 → 仍 32 行）；
/// B) 窗口全 Long 行时，after-bottom 整窗重锚超预算 → 跳过上方过扫（可见区已着色、
///    done=true 不空转），`full_reparse` 只发生一次而非「填充 + 整窗重锚」两次。
#[gpui::test]
fn syntect_fill_deferred_budgets_lookback_and_reanchor(cx: &mut TestAppContext) {
    // A) 回看预算：前 16 行 Long（4200B），之后 45 行 Normal（1200B）；vis_top=16。
    let mut a_lines: Vec<String> = (0..16).map(|_| "y".repeat(4_200)).collect();
    for _ in 16..61 {
        a_lines.push("z".repeat(1_200));
    }
    let text_a = a_lines.join("\n");
    cx.update(crate::test_support::bind_local_keymaps);
    let ed_a = {
        let (host, cx) = cx.add_window_view(|_, cx| {
            let ed = cx.new(|cx| CodeEditor::new(cx));
            ed.update(cx, |ed, _| {
                ed.set_text(&text_a);
            });
            Host { ed }
        });
        cx.update(|_, cx| host.read(cx).ed.clone())
    };
    // 清空主高亮器缓存（初始渲染可能已建缓存），避免掩盖 fill_budget_end 的预算判定。
    cx.update(|cx| ed_a.update(cx, |e, _| e.test_invalidate_highlighter()));
    let (range_a, done_a) = cx.update(|cx| {
        ed_a.update(cx, |e, _| e.test_fill_step(0, 60, 16))
    });
    assert_eq!(range_a.0, 16, "补色从可见顶 16 开始");
    // 恢复预算：回看字节预算 = HL_FILL_BUDGET_BYTES/2 = 64KiB/2 = 32KiB → 16 行
    // Long(4200B) 只容 7 行回看（29400B；第 8 行 33600B 超）；行预算 32 / 字节预算
    // 64KiB → 回看 29400B + 30 行 Normal(1200B) = 65400B ≤ 64KiB（第 31 行 66600B 超）
    // → 首步到行 45（16+29）。旧路径不把回看计入预算 → 仍 32 行到 47。
    assert_eq!(
        range_a.1, 45,
        "回看字节应计入预算（7 行回看 + 30 行 → 45）；old 不计回看/32 行帧 → 47"
    );
    assert!(!done_a, "首步未覆盖整窗");

    // B) 顶部过扫前缀/整窗重锚预算：100 行全 Long（4200B）；window [0,80]，vis_top=60。
    //    首帧 full_reparse 锚点 = 60 − lookback(7) = 53；可见区补完后上方过扫前缀
    //    [new_base=0, tail=53] 共 54 行 ≈227KiB > 前缀字节预算 64KiB → after-bottom
    //    过扫必须 BudgetDenied 延后（不得再整窗重锚）。
    let text_b = (0..100)
        .map(|_| "w".repeat(4_200))
        .collect::<Vec<_>>()
        .join("\n");
    let ed_b = {
        let (host, cx) = cx.add_window_view(|_, cx| {
            let ed = cx.new(|cx| CodeEditor::new(cx));
            ed.update(cx, |ed, _| {
                ed.set_text(&text_b);
            });
            Host { ed }
        });
        cx.update(|_, cx| host.read(cx).ed.clone())
    };
    // 清空主高亮器缓存（在初始渲染之后），确保首步走 full_reparse（base=lo_l-lookback > 0）。
    cx.update(|cx| ed_b.update(cx, |e, _| e.test_invalidate_highlighter()));
    let r0 = cx.update(|cx| ed_b.read(cx).test_highlighter_reparse_count());
    let mut last_end = 59usize;
    let mut done_b = false;
    let mut steps = 0usize;
    while !done_b && steps < 10 {
        let (rb, db) = cx.update(|cx| {
            ed_b.update(cx, |e, _| e.test_fill_step(0, 80, 60))
        });
        assert_eq!(rb.0, 60, "补色起点从可见顶 60 开始");
        assert!(rb.1 >= 60 && rb.1 <= 80, "本帧着色上限应在 [60,80]");
        assert!(
            rb.1 > last_end || db,
            "每步应推进（或当步收口）：range={:?} done={db}",
            rb
        );
        last_end = last_end.max(rb.1);
        done_b = db;
        steps += 1;
    }
    assert!(
        steps <= 10,
        "32 行/64KiB 预算（含回看字节）下应在有限步内补完"
    );
    assert_eq!(last_end, 80, "最终应覆盖可见区 60..=80");
    let r1c = cx.update(|cx| ed_b.read(cx).test_highlighter_reparse_count());
    assert_eq!(
        r1c - r0,
        1,
        "after-bottom 过扫前缀超预算应延后（旧路径会再整窗 full_reparse → 2 次）"
    );
    assert!(
        done_b,
        "可见区补完 + 过扫超预算延后 → 会话收口 done=true（不空转 RAF）"
    );
    // 再步进同窗口：不得再触发 full_reparse、done 保持 true。
    let (_r2, d2) = cx.update(|cx| {
        ed_b.update(cx, |e, _| e.test_fill_step(0, 80, 60))
    });
    let r2c = cx.update(|cx| ed_b.read(cx).test_highlighter_reparse_count());
    assert_eq!(r2c, r1c, "过扫延后后同窗口步进不得再解析");
    assert!(d2, "done 保持 true");
}



// ---------------------------------------------------------------------------
// 背景 Long 行高亮（Long：4096B < len <= 16384B）异步路径
// ---------------------------------------------------------------------------

/// 构造一条约 `bytes` 字节的 JS Long 行（重复语句，无括号字符；前后为 Normal 行，
/// 便于与独立 `Highlighter` 同步参考样式逐位对拍）。
fn long_hl_js_code_line(bytes: usize, tag: &str) -> String {
    let mut line = String::with_capacity(bytes);
    let mut i = 0usize;
    while line.len() < bytes {
        line.push_str(&format!("let {tag}_{i} = {i}; "));
        i += 1;
    }
    assert!(
        line.len() > 4_096 && line.len() <= 16_384,
        "夹具应为 Long 行（实际 {} B）",
        line.len()
    );
    line
}

fn long_hl_js_fixture(bytes: usize) -> String {
    let long = long_hl_js_code_line(bytes, "v");
    format!("const before = 1;\n{long}\nlet after = 2;")
}

/// 不 settle（避免在测量/调度前触发真实渲染）创建带语法的编辑器。
fn open_long_hl_fixture<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    language: Option<&str>,
) -> (Entity<Host>, &'a mut VisualTestContext) {
    cx.update(crate::test_support::bind_local_keymaps);
    let lang = language.map(str::to_owned);
    let (host, cx) = cx.add_window_view(|_window, cx| {
        let ed = cx.new(|cx| CodeEditor::new(cx));
        Host { ed }
    });
    let cx = cx as &mut VisualTestContext;
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| {
            ed.set_text(text);
            ed.set_language(lang.as_deref());
        });
    });
    (host, cx)
}

/// 独立 `Highlighter` 同步参考（旧路径语义）：返回 `[lo..=hi]` 每行经
/// `merge_highlights`（无选区）后的最终样式。
fn long_hl_reference_styles(
    text: &str,
    lo: usize,
    hi: usize,
    language: Option<&str>,
    dark: bool,
) -> Vec<Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>> {
    let buffer = Buffer::new(text);
    let mut hl = Highlighter::new();
    hl.set_language(language);
    hl.set_dark(dark);
    let raw = hl.highlight_window(&buffer, lo, hi, 16).to_vec();
    raw.iter()
        .map(|runs| {
            let styles: Vec<_> = runs
                .iter()
                .map(|(r, c)| {
                    (
                        r.clone(),
                        gpui::HighlightStyle {
                            color: Some(*c),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            crate::merge_highlights(&styles, None, gpui::Hsla::default(), &[])
        })
        .collect()
}

/// 泵测试执行器 + 真实时间等待后台 Long 行任务落地。
fn pump_long_hl_until(
    cx: &mut VisualTestContext,
    ed: &Entity<CodeEditor>,
    max_iters: usize,
    mut pred: impl FnMut(&CodeEditor) -> bool,
) {
    for _ in 0..max_iters {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(8));
        cx.run_until_parked();
        if cx.update(|_, cx| pred(ed.read(cx))) {
            return;
        }
    }
    let stats = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    panic!("后台 Long 行任务未在 {max_iters} 轮内完成（stats={stats:?}）");
}

#[gpui::test]
fn long_line_background_highlight_async_matches_reference(cx: &mut TestAppContext) {
    let text = long_hl_js_fixture(8_192);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    let first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    assert_eq!(first.len(), 3);
    assert!(
        first.iter().all(|(_, styles)| styles.is_empty()),
        "首帧 Long 窗口应渲染纯文本占位（不同步解析/转换）: {first:?}"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "UI 线程主高亮器不得同步解析 Long 行"
    );
    let (_, conv0, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_eq!(conv0, 0, "占位帧不得转换 Long 行样式");
    let (spawns0, _, landings0, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns0, 1, "Long 窗口应调度一次后台任务");
    assert_eq!(landings0, 0, "后台任务尚未落地");

    pump_long_hl_until(cx, &ed, 800, |e| e.test_long_hl_stats().2 >= 1);
    let (spawns1, completed1, landings1, stale1) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns1, 1, "同窗口连续帧不得重复 spawn（单飞）");
    assert!(completed1 >= 1, "后台任务应完成");
    assert_eq!(landings1, 1, "后台结果应落地一次");
    assert_eq!(stale1, 0, "当前结果不应被当陈旧丢弃");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_worker_parse_count()) >= 3,
        "后台隔离高亮器应解析窗口内 Normal + Long 行"
    );

    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
    });
    let reference = long_hl_reference_styles(&text, 0, 2, Some("javascript"), false);
    for i in 0..3 {
        assert_eq!(
            rendered[i].1, reference[i],
            "第 {i} 行（含 Long 行与相邻 Normal 行）样式应与同步参考解析逐位一致"
        );
    }
    assert!(
        rendered[1].1.iter().any(|(_, s)| s.color.is_some()),
        "Long 行落地后应有着色"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "背景结果不得经 UI 主高亮器解析"
    );

    let (_, conv1, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let rendered2 = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    assert_eq!(rendered2, rendered, "第二帧复用已落地样式，逐位一致");
    let (_, conv2, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_eq!(conv2, conv1, "第二帧不得新增样式转换");
    let (spawns2, completed2, landings2, _) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns2, 1, "已覆盖窗口第二帧不得重新调度");
    assert_eq!(completed2, completed1, "第二帧不得新增后台解析");
    assert_eq!(landings2, 1, "第二帧不得重复落地");
}

#[gpui::test]
fn long_line_edit_discards_stale_bg_result_and_reschedules(cx: &mut TestAppContext) {
    let text = long_hl_js_fixture(4_600);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let version0 = cx.update(|_, cx| ed.read(cx).version());

    let first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    assert!(first.iter().all(|(_, styles)| styles.is_empty()));
    let (spawns0, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns0, 1);

    // 编辑推进版本（在文首插入一行）：旧版本在途结果应被作废/忽略。
    // 用无 notify 的 `apply_replaces`，避免测试执行器提前渲染并调度新任务干扰观测。
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            ed.apply_replaces(&[(0..0, "// edited\n".to_string())]);
        });
    });
    let version1 = cx.update(|_, cx| ed.read(cx).version());
    assert_ne!(version1, version0, "编辑应推进 buffer 版本");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_installed_rows()),
        0,
        "编辑后已落地/占位背景状态应清空"
    );
    pump_long_hl_until(cx, &ed, 800, |e| {
        let s = e.test_long_hl_stats();
        s.1 >= 1 && s.3 >= 1
    });
    let (_, completed1, landings1, stale1) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(completed1 >= 1, "旧后台任务应完成");
    assert!(stale1 >= 1, "旧版本结果落地应被判陈旧丢弃");
    assert_eq!(landings1, 0, "陈旧结果不得安装");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_installed_rows()),
        0,
        "陈旧结果不得写入已落地行表"
    );

    // 新版本渲染：未覆盖 → 占位并重新调度（新代际）。
    let edited = cx.update(|_, cx| ed.read(cx).text_string());
    assert_eq!(edited.lines().count(), 4);
    let new_first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 3, cx)
        })
    });
    assert!(
        new_first.iter().all(|(_, styles)| styles.is_empty()),
        "新版本首帧仍应为占位（不冻结错误颜色）: {new_first:?}"
    );
    let (spawns2, _, landings2, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(spawns2 >= 2, "新版本未覆盖窗口应重新调度后台任务");
    assert_eq!(landings2, 0);
    pump_long_hl_until(cx, &ed, 800, |e| e.test_long_hl_stats().2 >= 1);

    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 3))
    });
    let reference = long_hl_reference_styles(&edited, 0, 3, Some("javascript"), false);
    for i in 0..4 {
        assert_eq!(
            rendered[i].1, reference[i],
            "编辑后第 {i} 行样式应与新版本同步参考一致"
        );
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "编辑后重调度仍不得经 UI 主高亮器解析"
    );
}

#[gpui::test]
fn long_line_language_change_discards_stale_and_reschedules(cx: &mut TestAppContext) {
    let text = long_hl_js_fixture(4_600);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let _ = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    let (spawns0, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns0, 1);

    // 语言切换：旧语言在途结果作废。
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| ed.set_language(Some("rust")));
    });
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_installed_rows()),
        0
    );
    pump_long_hl_until(cx, &ed, 800, |e| {
        let s = e.test_long_hl_stats();
        s.1 >= 1 && s.3 >= 1
    });
    let (_, _, landings1, stale1) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(landings1, 0, "换语言前的旧结果不得落地");
    assert!(stale1 >= 1, "换语言后旧结果应判陈旧丢弃");

    let new_first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    assert!(new_first.iter().all(|(_, styles)| styles.is_empty()));
    let (spawns2, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(spawns2 >= 2, "换语言后应重新调度后台任务");
    pump_long_hl_until(cx, &ed, 800, |e| e.test_long_hl_stats().2 >= 1);

    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
    });
    let reference = long_hl_reference_styles(&text, 0, 2, Some("rust"), false);
    for i in 0..3 {
        assert_eq!(
            rendered[i].1, reference[i],
            "换语言后第 {i} 行样式应与 rust 同步参考一致"
        );
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0
    );
}

#[gpui::test]
fn long_line_theme_change_discards_stale_and_reschedules(cx: &mut TestAppContext) {
    let text = long_hl_js_fixture(4_600);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let _ = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    let (spawns0, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns0, 1);

    // 切暗色并真实渲染一帧（sync_render_state 推进样式修订 + 作废背景结果）。
    cx.update(|_, cx| {
        ui::theme::Theme::set(ui::theme::ThemeMode::Dark, cx);
    });
    settle(cx);
    pump_long_hl_until(cx, &ed, 800, |e| {
        let s = e.test_long_hl_stats();
        s.3 >= 1 && s.2 >= 1
    });
    let (_, _, landings, stale) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(stale >= 1, "切主题后旧明暗结果应判陈旧丢弃");
    assert!(landings >= 1, "切主题后新结果应落地");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "主题切换重解析仍应在后台隔离高亮器完成"
    );

    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    let reference = long_hl_reference_styles(&text, 0, 2, Some("javascript"), true);
    for i in 0..3 {
        assert_eq!(
            rendered[i].1, reference[i],
            "暗色下第 {i} 行样式应与暗色同步参考一致"
        );
    }
    cx.update(|_, cx| {
        ui::theme::Theme::set(ui::theme::ThemeMode::Light, cx);
    });
    settle(cx);
}

#[gpui::test]
fn long_line_scroll_to_new_window_schedules_and_reuses_installed(cx: &mut TestAppContext) {
    let long1 = long_hl_js_code_line(4_200, "a");
    let long2 = long_hl_js_code_line(4_200, "b");
    let mut lines = vec!["const top = 1;".to_string(), long1];
    for i in 0..188 {
        lines.push(format!("const n{i} = {i};"));
    }
    lines.push(long2);
    lines.push("const tail = 3;".to_string());
    let text = lines.join("\n");
    let total = lines.len(); // 192 行：Long 在 1 与 190（远离首屏渲染窗口）
    assert_eq!(total, 192);
    let second_long = 190usize;

    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    assert!(first.iter().all(|(_, styles)| styles.is_empty()));
    pump_long_hl_until(cx, &ed, 800, |e| e.test_long_hl_stats().2 >= 1);
    let (spawns1, _, landings1, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(spawns1 >= 1, "Long 窗口应已调度后台任务");
    assert!(landings1 >= 1, "首个后台结果应已落地");
    let rendered_first = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 2))
    });
    let reference_first = long_hl_reference_styles(&text, 0, 2, Some("javascript"), false);
    for i in 0..3 {
        assert_eq!(rendered_first[i].1, reference_first[i]);
    }
    let (_, conv_before_scroll, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let (spawns_before_scroll, _, landings_before_scroll, _) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());

    // 滚入含新 Long（行 190）的窗口 [2..191]：整窗超出现有单一解析原点覆盖范围
    // （旧结果覆盖 0..2）→ 必须整窗占位并调度新后台任务（不得只复用旧原点行 2
    // 与新原点行混排）。
    let partial = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 2, 191, cx)
        })
    });
    assert_eq!(partial.len(), 190);
    assert!(
        partial.iter().all(|(_, styles)| styles.is_empty()),
        "跨解析原点覆盖的可见窗口应整窗占位，等待单一原点结果落地: {:?}",
        partial[0].1
    );
    let new_long_idx = second_long - 2;
    assert!(
        partial[new_long_idx].1.is_empty(),
        "尚未落地的新 Long 行（逻辑 {second_long}）首帧应为占位，不得同步解析"
    );
    assert!(
        partial[new_long_idx + 1].1.is_empty(),
        "未覆盖行（逻辑 {}）首帧应为占位",
        second_long + 1
    );
    let (spawns2, _, landings2, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(
        spawns2 > spawns_before_scroll,
        "滚动到未覆盖 Long 窗口应调度新后台任务（{spawns_before_scroll} → {spawns2}）"
    );
    assert_eq!(landings2, landings_before_scroll, "新窗口任务尚未落地");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "滚动首帧不得同步解析 Long 行"
    );
    let _ = conv_before_scroll;

    pump_long_hl_until(cx, &ed, 1200, |e| {
        e.test_long_hl_stats().2 > landings_before_scroll
    });
    let rendered_scroll = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 2, 191))
    });
    let reference_scroll = long_hl_reference_styles(&text, 2, 191, Some("javascript"), false);
    for i in 0..190 {
        assert_eq!(
            rendered_scroll[i].1, reference_scroll[i],
            "滚动新窗口第 {} 行（逻辑 {}）应与同步参考一致",
            i,
            2 + i
        );
    }
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        0,
        "滚动补齐后仍不得经 UI 主高亮器解析"
    );
}

/// 长文档夹具：Long 行位于视口（默认顶部若干行）之外，避免真实帧自动渲染
/// 的可见区提前调度/覆盖手控窗口的后台 Long-HL 观测。
fn long_hl_tall_fixture() -> String {
    let long = long_hl_js_code_line(4_600, "v");
    let mut lines: Vec<String> = (0..120)
        .map(|i| format!("let row_{i} = {i};"))
        .collect();
    lines[100] = long;
    lines.join("\n")
}

#[gpui::test]
fn long_line_undo_redo_pending_invalidated_and_reschedules(cx: &mut TestAppContext) {
    let text = long_hl_tall_fixture();
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    cx.simulate_resize(size(px(900.), px(20.)));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 可撤销编辑推进版本（文首插行，Long 由 100 位移到 101）；渲染调度版本 N 的
    // 后台 Long-HL 任务（保持 pending）。
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| ed.insert_text("let edited = 0;\n", cx));
    });
    let edited = cx.update(|_, cx| ed.read(cx).text_string());
    let first = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 97, 103, cx)
        })
    });
    assert!(first.iter().all(|(_, styles)| styles.is_empty()));
    let (spawns1, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(spawns1 >= 1, "编辑后未覆盖窗口应调度后台任务");
    assert!(cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()));

    // undo（逐编辑 replace_region 路径）：推进版本必须立即作废在途 pending/已落地行。
    let spawns_before_undo = spawns1;
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_undo(cx);
            assert!(
                !ed.test_long_hl_pending_exists(),
                "undo 推进版本后必须立即清 pending"
            );
            assert_eq!(
                ed.test_long_hl_installed_rows(),
                0,
                "undo 后旧版本已落地行不得残留"
            );
        });
    });
    assert_eq!(cx.update(|_, cx| ed.read(cx).text_string()), text);

    // 回退后重新调度 pending，再 redo 推进版本：同为逐编辑路径，必须再次作废。
    let second = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 97, 103, cx)
        })
    });
    assert!(second.iter().all(|(_, styles)| styles.is_empty()));
    let (spawns2, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(
        spawns2 > spawns_before_undo,
        "undo 后未覆盖窗口应重新调度后台任务（{spawns_before_undo}→{spawns2}）"
    );
    assert!(cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()));
    let spawns_before_redo = spawns2;
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_redo(cx);
            assert!(
                !ed.test_long_hl_pending_exists(),
                "redo 推进版本后必须立即清 pending"
            );
            assert_eq!(
                ed.test_long_hl_installed_rows(),
                0,
                "redo 后旧版本已落地行不得残留"
            );
        });
    });
    assert_eq!(cx.update(|_, cx| ed.read(cx).text_string()), edited);

    // redo 后重新调度 pending（新版本）；此前 undo/redo 前在途的旧版本结果应判陈旧丢弃。
    let third = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 97, 103, cx)
        })
    });
    assert!(third.iter().all(|(_, styles)| styles.is_empty()));
    let (spawns3, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(
        spawns3 > spawns_before_redo,
        "redo 后未覆盖窗口应重新调度后台任务（{spawns_before_redo}→{spawns3}）"
    );
    pump_long_hl_until(cx, &ed, 800, |e| {
        let s = e.test_long_hl_stats();
        s.2 >= 1 && s.3 >= 2
    });
    let stale1 = cx.update(|_, cx| ed.read(cx).test_long_hl_stats().3);
    assert!(
        stale1 >= 2,
        "undo/redo 前在途的旧版本结果应逐代判陈旧丢弃（stale={stale1}）"
    );
    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 97, 103))
    });
    let reference = long_hl_reference_styles(&edited, 97, 103, Some("javascript"), false);
    for i in 0..7 {
        assert_eq!(
            rendered[i].1, reference[i],
            "redo 重调度落地后第 {} 行样式应与同步参考一致",
            97 + i
        );
    }
}

#[gpui::test]
fn long_line_replace_append_pending_invalidated_and_sticky_reschedules(
    cx: &mut TestAppContext,
) {
    let text = long_hl_js_fixture(4_600);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    cx.simulate_resize(size(px(900.), px(20.)));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    let _ = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 2, cx)
        })
    });
    let (spawns0, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns0, 1);
    assert!(cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()));

    // replace（apply_replaces → apply_edit_synced 推进版本）立即作废 pending。
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            ed.apply_replaces(&[(0..0, "let replaced = 0;\n".to_string())]);
        });
    });
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()),
        "replace 推进版本后必须清 pending"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_installed_rows()),
        0
    );

    // 新版本再调度 pending，随后 append_mounted_chunk 推进版本也必须作废 pending。
    let _ = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 3, cx)
        })
    });
    let (spawns1, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns1, 2);
    assert!(cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()));
    let chunk = "\nlet appended = 9;";
    cx.update(|_, cx| {
        ed.update(cx, |ed, _| {
            ed.append_mounted_chunk(
                chunk,
                chunk.trim_start_matches('\n').len(),
                crate::editor::buffer::LineWidthHistogram::new(),
            );
        });
    });
    let after_append = cx.update(|_, cx| ed.read(cx).text_string());
    assert!(after_append.ends_with("let appended = 9;"));
    assert!(
        !cx.update(|_, cx| ed.read(cx).test_long_hl_pending_exists()),
        "append 推进版本后必须清 pending"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_installed_rows()),
        0
    );

    // 不渲染正文窗口，直接走 Sticky 空闲调度：陈旧 pending 已清 + 上下文已同步 →
    // 应立刻发起新后台任务；落地后 Sticky Long 行有配色（不卡空白占位）。
    let long_row = 2usize; // 行 0 replaced，行 1 before，行 2 Long
    cx.update(|_, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_schedule_long_hl_sticky_if_idle(long_row, cx)
        });
    });
    let (spawns2, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns2, 3, "append 后 Sticky 空闲调度应发起新后台任务");
    pump_long_hl_until(cx, &ed, 1200, |e| {
        let s = e.test_long_hl_stats();
        s.2 >= 1 && s.3 >= 1
    });
    let sticky = cx.update(|_, cx| ed.update(cx, |ed, _| ed.test_sticky_row_styles(long_row)));
    assert!(
        !sticky.is_empty(),
        "Sticky Long 行落地后不得卡在空白占位: {sticky:?}"
    );
    assert!(
        sticky.iter().any(|(_, s)| s.color.is_some()),
        "Sticky Long 行应有语法配色: {sticky:?}"
    );

    // 再渲染整个可见窗口 [0..4]（超出 Sticky 结果覆盖 0..2）→ 重新调度并补齐。
    let _ = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 0, 4, cx)
        })
    });
    let (spawns3, _, _, _) = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert!(
        spawns3 >= 4,
        "可见窗口超出 Sticky 结果覆盖应调度新后台任务（spawns={spawns3}）"
    );
    pump_long_hl_until(cx, &ed, 1200, |e| e.test_long_hl_stats().2 >= 2);
    let rendered = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 0, 4))
    });
    let reference = long_hl_reference_styles(&after_append, 0, 4, Some("javascript"), false);
    for i in 0..5 {
        assert_eq!(
            rendered[i].1, reference[i],
            "append 后第 {i} 行样式应与新版本同步参考一致"
        );
    }
}

/// 多行块注释跨 >32 行、内含两条长行的夹具（行 200 `/*`，行 260 `*/`；
/// Long 行在 215 与 245）；构造位于文档深处（视口顶部之外）避免真实帧自动渲染
/// 抢调度。注释内行写成若脱离注释会被当作代码着色的形态。
fn long_hl_comment_construct_fixture() -> String {
    let long_a = long_hl_js_code_line(4_200, "ca");
    let long_b = long_hl_js_code_line(4_200, "cb");
    let mut lines: Vec<String> = (0..320)
        .map(|i| format!("let prefix_{i} = {i};"))
        .collect();
    lines[200] = "/*".to_string();
    for i in 201..=259 {
        lines[i] = format!("let inside_{i} = {i};");
    }
    lines[215] = long_a;
    lines[245] = long_b;
    lines[260] = "*/".to_string();
    for i in 261..320 {
        lines[i] = format!("let after_{i} = {i};");
    }
    lines.join("\n")
}

#[gpui::test]
fn long_line_multiline_construct_parse_origin_consistency(cx: &mut TestAppContext) {
    let text = long_hl_comment_construct_fixture();
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    cx.simulate_resize(size(px(900.), px(20.)));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());

    // 窗口 A [210..230]：含 Long 行 215，回看覆盖块注释起点（行 200）→ 与整档参考一致。
    let a0 = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 210, 230, cx)
        })
    });
    assert!(a0.iter().all(|(_, styles)| styles.is_empty()));
    pump_long_hl_until(cx, &ed, 1200, |e| e.test_long_hl_stats().2 >= 1);
    let a1 = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 210, 230))
    });
    let ref_a = long_hl_reference_styles(&text, 210, 230, Some("javascript"), false);
    for i in 0..21 {
        assert_eq!(
            a1[i].1, ref_a[i],
            "窗口 A 第 {} 行应匹配含注释起点的参考解析",
            210 + i
        );
    }
    let (spawns_a, completed_a, landings_a, _) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns_a, 1, "窗口 A 应只调度一次");
    assert_eq!(completed_a, 1, "窗口 A 只解析一次");
    assert_eq!(landings_a, 1, "窗口 A 结果落地一次");
    let parse_before_reuse = cx.update(|_, cx| ed.read(cx).test_long_hl_worker_parse_count());

    // 已接受结果覆盖 [194..230]（含回看前缀）：滚动到覆盖内窗口 [210..225] 复用
    // 同一原点，不重新解析。
    let within = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 210, 225, cx)
        })
    });
    let ref_within = long_hl_reference_styles(&text, 210, 225, Some("javascript"), false);
    for i in 0..16 {
        assert_eq!(
            within[i].1, ref_within[i],
            "覆盖内窗口第 {} 行应复用同一解析原点",
            210 + i
        );
    }
    let (spawns_reuse, completed_reuse, landings_reuse, _) =
        cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(spawns_reuse, 1, "覆盖内滚动不得新调度后台任务");
    assert_eq!(completed_reuse, 1, "覆盖内滚动不得新增后台解析");
    assert_eq!(landings_reuse, 1, "覆盖内滚动不得重复落地");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_worker_parse_count()),
        parse_before_reuse,
        "覆盖内滚动不得新增 worker parse"
    );

    // 窗口 B [235..250]：含 Long 行 245；请求安装区间 [219..250]，新 worker 解析
    // 原点在注释内部（行 203，未见过 `/*`）→ 必须整段覆盖 [219..250]（不能保留
    // 旧原点行 219..230）。
    let b0 = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 235, 250, cx)
        })
    });
    assert!(b0.iter().all(|(_, styles)| styles.is_empty()));
    pump_long_hl_until(cx, &ed, 1200, |e| e.test_long_hl_stats().2 >= 2);
    let installed_b = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 219, 250))
    });
    let ref_b = long_hl_reference_styles(&text, 219, 250, Some("javascript"), false);
    let ref_doc_origin = long_hl_reference_styles(&text, 210, 250, Some("javascript"), false);
    assert_ne!(
        ref_b[0], ref_doc_origin[9],
        "夹具应能区分两种解析原点（行 219 着色不同），否则混合回归不可判"
    );
    for i in 0..32 {
        assert_eq!(
            installed_b[i].1, ref_b[i],
            "窗口 [219..250] 必须全窗来自新结果同一解析原点（行 {}），不得混入旧原点行",
            219 + i
        );
    }

    // 窗口 [210..250] 横跨旧原点（194..218）与新原点（219..250）→ 必须整窗占位并
    // 重调度，禁止混排；新请求回看覆盖注释起点 → 落地后整窗匹配含注释起点的参考。
    let mixed = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 210, 250, cx)
        })
    });
    assert!(
        mixed.iter().all(|(_, styles)| styles.is_empty()),
        "跨解析原点窗口必须整窗占位，不得混合不同原点行"
    );
    pump_long_hl_until(cx, &ed, 1200, |e| e.test_long_hl_stats().2 >= 3);
    let fixed = cx.update(|window, cx| {
        ed.update(cx, |ed, _| ed.test_build_rows_snapshot(window, 210, 250))
    });
    for i in 0..41 {
        assert_eq!(
            fixed[i].1, ref_doc_origin[i],
            "覆盖重算后第 {} 行应按含注释起点的原点着色",
            210 + i
        );
    }

    // 最终覆盖内滚动 [212..248] 复用，不新调度/解析。
    let stats_before = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    let parse_before = cx.update(|_, cx| ed.read(cx).test_long_hl_worker_parse_count());
    let reuse = cx.update(|window, cx| {
        ed.update(cx, |ed, cx| {
            ed.test_build_rows_snapshot_with_cx(window, 212, 248, cx)
        })
    });
    let ref_reuse = long_hl_reference_styles(&text, 212, 248, Some("javascript"), false);
    for i in 0..37 {
        assert_eq!(
            reuse[i].1, ref_reuse[i],
            "最终覆盖内第 {} 行应复用已落地原点样式",
            212 + i
        );
    }
    let stats_after = cx.update(|_, cx| ed.read(cx).test_long_hl_stats());
    assert_eq!(stats_after, stats_before, "最终覆盖内滚动不得新调度/解析/落地");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_long_hl_worker_parse_count()),
        parse_before
    );
}

/// `restore_view_and_selection` 对多字节中部偏移必须先夹到缓冲边界再向下取整到字符
/// 边界（避免非法选区）；越界仍夹到缓冲末尾。
#[gpui::test]
fn restore_view_and_selection_snaps_multibyte_offsets(cx: &mut TestAppContext) {
    // 字节布局：a=0..1，中=1..4（2/3 在字符中部），b=4..5，\n=5..6，😀=6..10（7/9 中部），x=10..11
    let (host, cx) = open(cx, "a中b\n😀x");
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.restore_view_and_selection(None, 2, 7));
    });
    let (sel, text) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (e.selection(), e.text_string())
    });
    assert_eq!(
        (sel.anchor(), sel.head()),
        (1, 6),
        "多字节中部偏移应向下取整到字符边界（2→1, 7→6）"
    );
    assert!(
        text.is_char_boundary(sel.anchor()) && text.is_char_boundary(sel.head()),
        "恢复后的选区端点必须在字符边界上"
    );
    assert_eq!(sel.range(), 1..6);

    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.restore_view_and_selection(None, 999, 999));
    });
    let sel2 = cx.update(|_, cx| ed.read(cx).selection());
    assert_eq!(
        (sel2.anchor(), sel2.head()),
        (text.len(), text.len()),
        "越界偏移仍应夹到缓冲末尾"
    );
}

#[gpui::test]
fn active_guide_info_matches_single_point_getters(cx: &mut TestAppContext) {
    // 每帧只算一次的 `active_guide_info` 必须与旧单点 getter（`active_pair` /
    // `active_guide_group`）逐项一致；含体空配对（open 行紧邻 close 行 → group None
    // 但 pair/col 仍存在，钩线照常）。
    let text = "fn a() {\n    if x {\n        y();\n    }\n    z();\n}\n{\n}\n";
    let (host, cx) = open(cx, text);
    for line in 0..8usize {
        let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(line, 0));
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
        });
        settle(cx);
        let (info_pair, info_group, info_col, info_color, old_pair, old_group, old_color, fallback) =
            cx.update(|_, cx| {
                let ed = host.read(cx).ed.read(cx);
                let (p, g, c, hl) = ed.test_active_guide_info();
                (
                    p,
                    g,
                    c,
                    hl,
                    ed.test_active_pair(),
                    ed.test_active_guide_group(),
                    ed.test_active_guide_highlight_color(),
                    ed.test_guide_colors().1,
                )
            });
        assert_eq!(info_pair, old_pair, "line {line}: active_pair 应一致");
        assert_eq!(info_group, old_group, "line {line}: active_guide_group 应一致");
        assert_eq!(
            info_color.unwrap_or(fallback),
            old_color,
            "line {line}: ActiveGuideInfo 高亮色应与旧 getter 同源（K153）"
        );
        match info_group {
            Some((col, _, _)) => assert_eq!(info_col, Some(col), "line {line}: 列应与 group 首项一致"),
            None => {
                if info_pair.is_some() {
                    assert!(info_col.is_some(), "line {line}: 体空配对仍应有引导列");
                } else {
                    assert!(info_col.is_none(), "line {line}: 无配对时列应为 None");
                }
            }
        }
    }
    // 体空配对断言：`{` 与 `}` 相邻两行 → pair Some、group None、col Some。
    let off_brace = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(7, 0));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off_brace..off_brace, cx));
    });
    settle(cx);
    let (p, g, c, hl) =
        cx.update(|_, cx| host.read(cx).ed.read(cx).test_active_guide_info());
    assert!(p.is_some(), "相邻开闭行应有关联括对");
    assert!(g.is_none(), "体空配对不应产 active 高亮组");
    assert!(c.is_some(), "体空配对仍应有引导列（钩线用）");
    assert!(hl.is_some(), "体空配对仍应有括对高亮色（钩线用）");
}

#[gpui::test]
fn build_rows_legacy_matches_oracle_across_folds_and_selection(cx: &mut TestAppContext) {
    let text: String = (0..60)
        .map(|i| format!("fn f{i}() {{\n    let v = {i};\n}}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    focus(&host, cx);

    let check = |host: &Entity<Host>, cx: &mut VisualTestContext, show_caret: bool, focused: bool| -> Result<(), String> {
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| {
                ed.test_build_rows_legacy_matches_oracle(
                    window, 0, 30, 0, show_caret, focused, cx,
                )
            })
        })
    };

    // 1) 折叠激活 + 坍缩光标：folded/active/caret/高亮均与旧 oracle 逐项一致。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, _| ed.test_toggle_fold_at(0));
    });
    settle(cx);
    let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(6, 3));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
    });
    settle(cx);
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("折叠+坍缩光标: {e}"));
    check(&host, cx, false, false).unwrap_or_else(|e| panic!("未聚焦/不画光标: {e}"));

    // 2) 非坍缩选区：选中部分行 → 命中行合并、未命中行跳过 merge 仍与旧输出逐字节一致。
    let a = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(4, 1));
    let b = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(9, 2));
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(a..b, cx));
    });
    settle(cx);
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("非坍缩选区: {e}"));
}

#[gpui::test]
fn row_bg_layer_present_without_active_or_fold_rows(cx: &mut TestAppContext) {
    // 无活动/折叠行时直接空返回（不构造透明占位行），外层容器仍在；
    // 聚焦后活动行底色几何与旧逐行流式 div 一致：y = rel × 渲染行网格吸附行距
    // （`pitch_for_line_height(lh·sf)/sf`，非整数行高下不是 rel×lh），且与 gutter
    // 活动行底色 y 对齐。
    let text: String = (0..30).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    let (host, cx) = open(cx, &text);
    assert!(
        cx.debug_bounds("ce-row-bg-layer").is_some(),
        "行底色叠层容器应始终保留"
    );
    assert!(cx.debug_bounds("ce-active-line-bg").is_none());
    assert!(cx.debug_bounds("ce-fold-row-bg").is_none());
    focus(&host, cx);
    // 默认字体下先验证第 3 行（既有覆盖）。
    {
        let sf = cx.update(|window, _| window.scale_factor());
        let (pitch, lh) = cx.update(|_, cx| {
            let ed = host.read(cx).ed.read(cx);
            (ed.test_row_pitch(sf), ed.test_metrics().1.max(1.))
        });
        let off2 = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(2, 0));
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.set_selection_range(off2..off2, cx));
        });
        settle(cx);
        let bg = cx
            .debug_bounds("ce-active-line-bg")
            .expect("聚焦光标行应渲染底色");
        assert!(
            (bg.origin.y.as_f32() - 2.0 * pitch).abs() < 0.6,
            "活动行底色 y 应按行网格 pitch 定位（{} vs {}）",
            bg.origin.y.as_f32(),
            2.0 * pitch
        );
        assert!(
            (bg.size.height.as_f32() - lh).abs() < 1.0,
            "活动行底色高应≈行高"
        );
    }
    // 默认字号 14.0 → lh=21.53846（非整数）→ 设备像素吸附行距 pitch
    // （headless sf=2 时 pitch=21.5，rel=10/20 与 rel×lh 差 0.38/0.77px；sf=1 时
    // pitch=22 差 4.6/9.2px）：第 10/20 行 y 必须精确落在 rel×pitch 行网格上。
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| {
            ed.set_font_override(Some(14.0));
            cx.notify();
        });
    });
    settle(cx);
    let sf = cx.update(|window, _| window.scale_factor());
    let (lh, pitch) = cx.update(|_, cx| {
        let ed = host.read(cx).ed.read(cx);
        (ed.test_metrics().1, ed.test_row_pitch(sf))
    });
    assert!(
        (lh - 21.53846).abs() < 0.02,
        "默认 14px 字号行高应≈21.53846（实得 {lh}）"
    );
    assert!(
        (pitch - lh).abs() > 0.02,
        "本夹具应触发非整数行高设备像素吸附：lh={lh} pitch={pitch} sf={sf}"
    );
    for &row in &[10usize, 20usize] {
        let off = cx.update(|_, cx| host.read(cx).ed.read(cx).offset_for_line_col(row, 0));
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
        });
        settle(cx);
        let bg = cx
            .debug_bounds("ce-active-line-bg")
            .expect("聚焦光标行应渲染底色");
        let want_y = row as f32 * pitch;
        assert!(
            (bg.origin.y.as_f32() - want_y).abs() < 0.11,
            "row {row}: 活动行底色 y 应 == rel×pitch={want_y}（实得 {}；rel×lh={}）",
            bg.origin.y.as_f32(),
            row as f32 * lh
        );
        let gbg = cx
            .debug_bounds("ce-gutter-active-bg")
            .expect("活动行行号格应渲染底色");
        assert!(
            (gbg.origin.y.as_f32() - bg.origin.y.as_f32()).abs() < 0.75,
            "row {row}: gutter 活动行底色 y={} 应与文本行底色 y={} 对齐",
            gbg.origin.y.as_f32(),
            bg.origin.y.as_f32()
        );
    }
}

/// legacy 行构建 oracle 边界回归：空文档 / 行首行尾 / 换行字节 / 幻影末行 /
/// 多字节边界 / word_hl / find active 分支全部与旧算法逐项一致。
#[gpui::test]
fn build_rows_legacy_oracle_covers_boundaries_word_hl_and_find(cx: &mut TestAppContext) {
    let check = |host: &Entity<Host>,
                 cx: &mut VisualTestContext,
                 show_caret: bool,
                 focused: bool|
     -> Result<(), String> {
        cx.update(|window, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| {
                ed.test_build_rows_legacy_matches_oracle(
                    window, 0, 40, 0, show_caret, focused, cx,
                )
            })
        })
    };
    let set_caret = |host: &Entity<Host>, cx: &mut VisualTestContext, off: usize| {
        cx.update(|_, cx| {
            let ed = host.read(cx).ed.clone();
            ed.update(cx, |ed, cx| ed.set_selection_range(off..off, cx));
        });
        settle(cx);
    };

    // 1) 空文档（0/1 行边界）。
    let (host, cx) = open(cx, "");
    focus(&host, cx);
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("空文档: {e}"));
    check(&host, cx, false, false).unwrap_or_else(|e| panic!("空文档未聚焦: {e}"));

    // 2) 行首/行尾/换行字节/幻影末行：文本 "abc\ndef\n"（len=8；行0=0..3、行1=4..7、
    //    幻影末行=8..8；偏移 3/7 是行尾换行字节位置，偏移 8 是幻影末行）。
    let (host, cx) = open(cx, "abc\ndef\n");
    focus(&host, cx);
    for off in [0usize, 3, 4, 7, 8] {
        set_caret(&host, cx, off);
        check(&host, cx, true, true).unwrap_or_else(|e| panic!("尾换行偏移 {off}: {e}"));
        check(&host, cx, true, false).unwrap_or_else(|e| panic!("尾换行偏移 {off} 未聚焦: {e}"));
    }

    // 3) 多字节字符边界 + 非坍缩选区：文本 "a中b\n😀x"（字符边界 0/1/4/5/6/10/11）。
    let (host, cx) = open(cx, "a中b\n😀x");
    focus(&host, cx);
    for off in [0usize, 1, 4, 5, 6, 10, 11] {
        set_caret(&host, cx, off);
        check(&host, cx, true, true).unwrap_or_else(|e| panic!("多字节偏移 {off}: {e}"));
    }
    cx.update(|_, cx| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |ed, cx| ed.set_selection_range(1..6, cx));
    });
    settle(cx);
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("多字节非坍缩选区: {e}"));

    // 4) word_hl 分支：单击行 0 第二个 foo 中部 → pin 激活、坍缩 → row_word_layers
    //    非空路径（合并层与旧输出逐字节一致）。
    let (host, cx) = open(cx, "foo bar foo\nbaz foo qux");
    focus(&host, cx);
    let (_, lh, gutter) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_metrics());
    let x = cx.update(|window, cx| {
        px(gutter + host.read(cx).ed.read(cx).test_char_boundary_x(window, 0, 9))
    });
    let y = px(lh * 0.5);
    simulate_multi_click(&mut *cx, point(x, y), 1);
    settle(cx);
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("word_hl 分支: {e}"));

    // 5) find active 分支：打开查找并扫 "foo" → find_row_overlays 叠层覆盖路径。
    let input = open_find(&host, cx);
    type_query(&host, cx, "foo", &input);
    let (open, _, n, _, _) = cx.update(|_, cx| host.read(cx).ed.read(cx).test_find_state());
    assert!(open && n > 0, "find 应激活并有命中（open={open} n={n}）");
    check(&host, cx, true, true).unwrap_or_else(|e| panic!("find active 分支: {e}"));
}

/// WY_TRACE 测试 RAII 守卫：无论正常返回还是 panic 都关闭本线程追踪、清空覆盖并删除
/// 临时输出文件（不触碰环境变量/其他线程）。
struct WyTraceGuard {
    out: std::path::PathBuf,
}

impl WyTraceGuard {
    fn new(out: std::path::PathBuf) -> Self {
        let _ = std::fs::remove_file(&out);
        crate::prof::set_trace_output_override(Some(out.clone()));
        Self { out }
    }
}

impl Drop for WyTraceGuard {
    fn drop(&mut self) {
        crate::prof::disable();
        let _ = std::fs::remove_file(&self.out);
    }
}

#[gpui::test]
fn wy_trace_emits_render_subsegments(cx: &mut TestAppContext) {
    // 只在本线程用输出覆盖（set_trace_output_override 同步开本线程 P.on），
    // 不改进程级 WY_TRACE 环境变量（避免并行测试互相污染）。
    let out = std::env::temp_dir().join(format!(
        "wy_trace_subseg_{}_{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let guard = WyTraceGuard::new(out.clone());

    let text = "fn main() {\n    let x = 1;\n    if x > 0 {\n        println!(\"{x}\");\n    }\n}\n";
    let (host, cx) = open(cx, text);
    focus(&host, cx);
    let lh = cx
        .update(|_, cx| host.read(cx).ed.read(cx).test_metrics().1)
        .max(1.);
    let p = point(px(80.), px(lh * 1.5));
    cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let _ = cx.refresh();
    cx.run_until_parked();

    let body = std::fs::read_to_string(&out).unwrap_or_default();
    drop(guard);
    let op_line = body
        .lines()
        .find(|l| l.contains("kind=ed_click") && l.contains("status=done"))
        .unwrap_or_else(|| panic!("WY_TRACE 应产出 ed_click done OP 行:\n{body}"));
    let breakdown = op_line
        .split_once(" | ")
        .map(|(_, b)| b)
        .unwrap_or_else(|| panic!("OP 行应包含 breakdown: {op_line}"));
    for label in [
        "ed.render",
        "ed.sync",
        "ed.build_rows",
        "ed.row_bg",
        "ed.indent",
        "ed.brackets",
        "ed.gutter",
        "ed.sticky",
        "ed.layout",
        "ed.prepaint",
        "ed.paint",
    ] {
        let prefix = format!("{label}=");
        let hits = breakdown
            .split_whitespace()
            .filter(|tok| tok.starts_with(&prefix))
            .count();
        assert_eq!(hits, 1, "breakdown 应恰含一次 {label}: {op_line}");
    }
}

/// headless 分账探针（ignored）：大档滚轮滚动一帧的 WY_TRACE OP breakdown（debug），
/// 用于验证新增 `ed.render`/`ed.sync`/`ed.indent`/`ed.brackets`/`ed.gutter`/`ed.row_bg`/
/// `ed.sticky`/`ed.layout` 子段能拆出残差归属（数字仅 headless debug 方向，真机以
/// 真 WY_TRACE 为准）。运行：
/// `cargo test -p editor bench_scroll_stage_breakdown_headless -- --ignored --nocapture`
#[gpui::test]
#[ignore]
fn bench_scroll_stage_breakdown_headless(cx: &mut TestAppContext) {
    let out = std::env::temp_dir().join(format!("wy_scroll_breakdown_{}.txt", std::process::id()));
    let guard = WyTraceGuard::new(out.clone());
    let text: String = (0..1200)
        .map(|i| {
            format!(
                "fn f{i}() {{\n    let x = {i};\n    if x > 0 {{\n        println!(\"{{x}}\");\n    }}\n}}\n"
            )
        })
        .collect();
    let (host, cx) = open(cx, &text);
    focus(&host, cx);
    let ed_b = cx.debug_bounds("code-editor").expect("编辑区应渲染");
    let pos = point(
        px(ed_b.origin.x.as_f32() + 120.),
        px(ed_b.origin.y.as_f32() + 80.),
    );
    let mut lines = Vec::new();
    for _ in 0..6 {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-90.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        cx.run_until_parked();
        let _ = cx.refresh();
        cx.run_until_parked();
    }
    let body = std::fs::read_to_string(&out).unwrap_or_default();
    drop(guard);
    for l in body.lines().filter(|l| l.contains("kind=ed_scroll")) {
        lines.push(l.to_string());
    }
    for l in lines.iter().rev().take(3) {
        println!("[BREAKDOWN] {l}");
    }
    assert!(!lines.is_empty(), "应产出 ed_scroll OP 行");
    let last = lines.last().cloned().unwrap_or_default();
    for label in [
        "ed.render=",
        "ed.sync=",
        "ed.build_rows=",
        "ed.row_bg=",
        "ed.indent=",
        "ed.brackets=",
        "ed.gutter=",
        "ed.sticky=",
        "ed.layout=",
        "ed.prepaint=",
        "ed.paint=",
    ] {
        assert!(last.contains(label), "OP 行应含 {label}: {last}");
    }
}

/// 探针（ignored）：高亮单帧同步解析预算 before/after —— 真实 `build_rows` 路径下
/// 逐帧记录 syntect parse 行数、重锚次数与墙钟（debug，headless）。覆盖滚动下移 /
/// 远跳 / 上滚 / 上滚停稳四类场景；用于校准并验证单帧同步解析上界。运行：
/// `cargo test -p editor bench_hl_sync_budget_frames -- --ignored --nocapture --test-threads=1`
#[gpui::test]
#[ignore]
fn bench_hl_sync_budget_frames(cx: &mut TestAppContext) {
    use std::time::Instant;
    let text: String = (0..4_000)
        .map(|i| format!("let v{i}: u32 = {i}; // comment c{i}\n"))
        .collect();
    // 校准：纯 syntect 逐行 parse 成本（与视口无关，只测 200 行）。
    {
        let st = crate::editor::highlight::syntax_set_ref();
        let syn = st.find_syntax_by_token("rust").unwrap();
        let b = Buffer::new(&text);
        let mut pp = syntect::parsing::ParseState::new(syn);
        // 预热：语法集/regex 引擎首次编译与语法懒加载不计入逐行成本。
        for r in 0..40 {
            let _ = pp.parse_line(b.line_text(r).as_ref(), st);
        }
        let mut pp = syntect::parsing::ParseState::new(syn);
        let t = Instant::now();
        for r in 40..240 {
            let _ = pp.parse_line(b.line_text(r).as_ref(), st);
        }
        let us = t.elapsed().as_micros();
        println!(
            "[HL-PROBE] calibration pure syntect 200 lines = {us}us ({:.0}us/line)",
            us as f64 / 200.0
        );
    }
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    // 确定性起点：清缓存后预热顶部 [0,120]（锚点 0，覆盖 0..=120）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(0, 120)));
    let nrows = 40usize;
    let frame = |label: &str, vis_top: usize, cx: &mut VisualTestContext| {
        let lo = vis_top.saturating_sub(nrows);
        let hi = vis_top + nrows * 2;
        let (parse0, rep0) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_parse_count(),
                e.test_highlighter_reparse_count(),
            )
        });
        let t = Instant::now();
        let rows = cx.update(|window, cx| {
            ed.update(cx, |e, _| {
                e.test_build_rows_window_unwarmed(window, lo, hi, vis_top)
            })
        });
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let (parse1, rep1, base, fill) = cx.update(|_, cx| {
            let e = ed.read(cx);
            (
                e.test_highlighter_parse_count(),
                e.test_highlighter_reparse_count(),
                e.test_highlighter_base(),
                e.test_hl_fill(),
            )
        });
        println!(
            "[HL-PROBE] {label} vis={vis_top} win=[{lo},{hi}] rows={} parse+{} reparse+{} {ms:.2}ms base={base} fill={fill:?}",
            rows.len(),
            parse1 - parse0,
            rep1 - rep0
        );
    };
    // 滚动下移：每帧步进 8 行 ×10（恢复预算分片补色 32 行/64KiB；起点 vis=40 →
    // 窗口从已覆盖 [0,120] 开始）。
    for k in 0..10 {
        frame("down", 40 + k * 8, cx);
    }
    // 远跳：vis=2000 同窗口连续 4 帧（首帧 + 分片推进 + 收尾；32 行/帧）。
    for _ in 0..4 {
        frame("far", 2_000, cx);
    }
    // 上滚：每帧步进 8 行 ×6（分片预算 32 行/64KiB）。
    for k in 1..=6 {
        frame("up", 2_000 - k * 8, cx);
    }
    // 上滚停稳：同窗口连续 4 帧。
    for _ in 0..4 {
        frame("up-stable", 2_000 - 6 * 8, cx);
    }
}

// ---------------------------------------------------------------------------
// P1-B S1：上滚顶部过扫缺口不触发整窗重锚（Partial 渲染 + 下一帧有界补齐）
// ---------------------------------------------------------------------------

#[gpui::test]
fn upscroll_top_overscan_gap_partial_render_fills_next_frame(cx: &mut TestAppContext) {
    // 恢复预算：顶部过扫前缀 256 行/64KiB、总范围 160 行/128KiB；仍用文档顶部小窗口
    // [2,12]（new_base=0，前缀 [0,4]=5 行、总范围 [0,12]=13 行），保持夹具紧凑并保留
    // Partial→有界补齐→缓存命中全链路覆盖。
    let text: String = (0..60)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    // 确定性重置主高亮器，再预热窗口 [20,30]（缓存 base=4、覆盖 4..=30）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    let _ = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 20, 30))
    });
    // 清 RowCache 基线，使「缺口行不入 RowCache」计数不受初始首屏渲染影响。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_clear_row_cache()));
    let (rep0, parse0, base0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(base0, 4, "预热窗口 [20,30] 锚点应为 20−16");
    let (_, rc_entries0) = cx.update(|_, cx| ed.read(cx).test_row_cache());
    assert_eq!(rc_entries0, 0, "清 RowCache 后基线为 0");
    let truth = long_hl_reference_styles(&text, 2, 12, Some("rust"), false);

    // 第一帧：上滚 lo=2 < base=4，可见 [6,12] 已覆盖 → Partial 渲染；顶部过扫
    // [2,4) 为 None（空样式占位、不写 RowCache），不得整窗重锚。
    let rows1 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 12, 6)
        })
    });
    assert_eq!(rows1.len(), 11);
    let (rep1, parse1, base1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(
        rep1, rep0,
        "Partial 帧不得触发整窗重锚（旧实现 pending→settle full_reparse +1）"
    );
    assert_eq!(parse1, parse0, "Partial 帧只取已覆盖子区间，零 syntect parse");
    assert_eq!(base1, base0, "Partial 帧不改主缓存锚点");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_pending()),
        None,
        "Partial 不得登记 pending"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
            .is_some_and(|(lo, hi, _)| lo == 2 && hi == 12),
        "应登记下一帧顶部过扫补齐"
    );
    for i in 0..2 {
        assert!(
            rows1[i].1.is_empty(),
            "顶部过扫缺口行 {} 应以空样式占位（不写错误颜色）",
            2 + i
        );
    }
    for (i, (_, styles)) in rows1.iter().enumerate().skip(2) {
        assert_eq!(
            styles, &truth[i],
            "已覆盖行 {} 应与 fresh oracle 逐行逐样式一致",
            2 + i
        );
    }
    let (_, rc_entries1) = cx.update(|_, cx| ed.read(cx).test_row_cache());
    assert_eq!(
        rc_entries1, 9,
        "仅新增已覆盖且未缓存的 9 行（4..=12）；缺失过扫 2 行不得写入 RowCache"
    );

    // 第二帧（同窗口）：有界补齐顶部过扫（前缀 [0,4]=5 行 ≤ 前缀预算 256 行/64KiB，
    // 总范围 13 行 ≤160）→ 整窗覆盖、全部行与 oracle 一致。
    let rows2 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 12, 6)
        })
    });
    let (rep2, parse2, base2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(rep2, rep0, "有界补齐不得触发整窗重锚（旧实现 settle +1）");
    assert_eq!(base2, 0, "补齐后 base 前移到 lo−16 饱和为 0");
    let fill_parses = parse2 - parse1;
    let prefix_rows = 4usize - 0 + 1;
    assert_eq!(
        fill_parses, prefix_rows,
        "补齐只解析前缀+边界（{prefix_rows} 行，回看 4+边界 1 ≤ 前缀预算 256 行/64KiB），实际 {fill_parses}"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
        None,
        "补齐后清登记"
    );
    for (i, (_, styles)) in rows2.iter().enumerate() {
        assert_eq!(
            styles, &truth[i],
            "补齐收敛后行 {} 应与 fresh oracle 逐行逐样式一致",
            2 + i
        );
    }
    let (_, rc_entries2) = cx.update(|_, cx| ed.read(cx).test_row_cache());
    assert_eq!(
        rc_entries2, 11,
        "补齐后过扫 2..=3 才入 RowCache（+2）"
    );

    // 第三帧：整窗命中缓存，零解析零新增。
    let rows3 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 12, 6)
        })
    });
    assert_eq!(rows3, rows2, "收敛后同窗口渲染逐位稳定");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        parse2,
        "收敛后同窗口应完全命中缓存（零解析）"
    );
}

// ---------------------------------------------------------------------------
// P1-B Sticky 只读复用主缓存/快照（零临时 Highlighter、零 parse、零主状态改动）
// ---------------------------------------------------------------------------

#[gpui::test]
fn sticky_reuses_main_cache_shared_style_scope_comment_string_opaque(cx: &mut TestAppContext) {
    let mut lines: Vec<String> = vec![
        "fn outer() {".to_string(),
        "    /* block comment start".to_string(),
        "    let hidden_alpha: u32 = 11;".to_string(),
        "    end block comment */".to_string(),
        "    let s = \"multi-line".to_string(),
        "    string body let not_keyword\";".to_string(),
        "    let normal_code: u32 = 42; // trailing comment".to_string(),
        format!("    let extreme = \"{}\";", "x".repeat(17_000)),
        "}".to_string(),
    ];
    for i in 9..46 {
        lines.push(format!("    let fill_{i}: u32 = {i};"));
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    // 主缓存覆盖 0..=40（含多行块注释/多行字符串/普通代码/Extreme opaque 行）。
    let body = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 0, 40))
    });
    // 行 1=块注释起始、行 2=块注释续行、行 4=多行字符串起始、行 5=字符串续行、
    // 行 6=普通代码（含尾注释）；续行在当前高亮器 parse_line 口径下可为空样式，
    // 但 Sticky 仍必须与正文逐位一致。
    let rows = [1usize, 2, 4, 5, 6];
    for &r in &[1usize, 4, 6] {
        assert!(!body[r].1.is_empty(), "行 {r} 正文应有非空样式（夹具前提）");
    }
    assert!(
        body[7].1.is_empty(),
        "Extreme opaque 行正文应为空样式（夹具前提）"
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_clear_sticky_hl_cache()));
    let (rep0, parse0, base0, pending0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
            e.test_highlighter_pending(),
        )
    });
    let (_, conv0, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    let reuse0 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());

    for &r in &rows {
        let sticky = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(r)));
        assert_eq!(
            sticky, body[r].1,
            "行 {r} Sticky 样式应与正文同行逐位一致（多行作用域/注释/字符串）"
        );
    }
    let (rep1, parse1, base1, pending1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
            e.test_highlighter_pending(),
        )
    });
    assert_eq!(parse1, parse0, "Sticky 主缓存复用不得新增主高亮器 syntect parse");
    assert_eq!(rep1, rep0, "Sticky 不得触发整窗重解析");
    assert_eq!(base1, base0, "Sticky 不得改主高亮器 base");
    assert_eq!(pending1, pending0, "Sticky 不得改主高亮器 pending");
    let (_, conv1, _) = cx.update(|_, cx| ed.read(cx).test_style_store_stats());
    assert_eq!(
        conv1, conv0,
        "主缓存命中应经 StyleLineStore 同键共享（正文已建条目 → 零新转换）"
    );
    let reuse1 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());
    assert_eq!(
        reuse1.0 - reuse0.0,
        rows.len() as u64,
        "主缓存复用命中应逐行计数（{reuse0:?}→{reuse1:?}）"
    );
    assert_eq!(reuse1.1, reuse0.1, "此用例不应走快照复用");
    assert_eq!(reuse1.2, reuse0.2, "主缓存命中不应走临时解析兜底");

    // Extreme opaque：仍为空样式且不调 syntect / 不增复用统计。
    let sticky_extreme = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(7)));
    assert_eq!(sticky_extreme, body[7].1, "Extreme Sticky 应与正文一致（空）");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_parse_count()),
        parse1,
        "Extreme Sticky 不得触发 syntect parse"
    );
    let reuse2 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());
    assert_eq!(reuse2, reuse1, "Extreme 分支不增复用/兜底统计");
}

#[gpui::test]
fn sticky_reuses_snapshot_after_main_cache_rewind_no_parse(cx: &mut TestAppContext) {
    let text: String = (0..1_500)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    // 顶部窗口 [0,60] 建主缓存；取行 0 正文样式作为预期。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(0, 60)));
    let expected_row0 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_line_styles(window, 0))
    });
    assert!(!expected_row0.is_empty(), "行 0 应有语法样式（夹具前提）");
    // 远跳下滚：顶窗沉降为快照，主缓存重锚到 984..=1050（不再覆盖行 0）。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(1_000, 1_050)));
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_base()),
        984,
        "远跳后主缓存锚点应在 1000−16"
    );
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_clear_sticky_hl_cache()));
    let (rep0, parse0, base0, pending0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
            e.test_highlighter_pending(),
        )
    });
    let reuse0 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());
    let sticky = cx.update(|_, cx| ed.update(cx, |e, _| e.test_sticky_row_styles(0)));
    assert_eq!(
        sticky, expected_row0,
        "快照回跳复用输出应与正文行 0 样式逐位一致"
    );
    let (rep1, parse1, base1, pending1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
            e.test_highlighter_pending(),
        )
    });
    assert_eq!(parse1, parse0, "快照复用不得新增 syntect parse");
    assert_eq!(rep1, rep0, "快照复用不得触发整窗重解析");
    assert_eq!(base1, base0, "快照只读查询不得改主缓存 base");
    assert_eq!(pending1, pending0, "快照只读查询不得改 pending");
    let reuse1 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());
    assert_eq!(reuse1.1 - reuse0.1, 1, "应命中一次快照（{reuse0:?}→{reuse1:?}）");
    assert_eq!(reuse1.0, reuse0.0, "主缓存不覆盖该行 → 主命中不增");
    assert_eq!(reuse1.2, reuse0.2, "快照命中不应走临时兜底解析");
}

#[gpui::test]
fn sticky_empty_cache_and_version_change_fall_back_without_stale_reuse(cx: &mut TestAppContext) {
    let mut lines: Vec<String> = (0..30)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
        .collect();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);

    // ① 空缓存（整篇替换/换语言后 force_full）：不能复用旧色，走临时兜底且主状态不变。
    // 失效 + 查询 + 兜底同一 update 内完成，避免测试帧刷新在中间重建缓存。
    let truth_empty = long_hl_reference_styles(&text, 0, 0, Some("rust"), false);
    let (stats0, sticky_empty, stats1, state0, state1) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.test_invalidate_highlighter();
            e.test_clear_sticky_hl_cache();
            let row_runs_before = e.test_hl_row_runs(0);
            assert_eq!(row_runs_before, 0, "失效后主缓存应为空（夹具前提）");
            let s0 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            let sticky = e.test_sticky_row_styles(0);
            let s1 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            (s0.4, sticky, s1.4, s0, s1)
        })
    });
    assert_eq!(
        sticky_empty, truth_empty[0],
        "空缓存 Sticky 临时兜底输出应与 fresh 解析一致"
    );
    assert_eq!(stats1.0, stats0.0, "空缓存不得主缓存命中");
    assert_eq!(stats1.1, stats0.1, "空缓存不得快照命中");
    assert_eq!(stats1.2 - stats0.2, 1, "空缓存应走临时兜底解析计数");
    assert_eq!(state1.1, state0.1, "临时兜底不得计入主高亮器 parse");
    assert_eq!(
        (state1.0, state1.2, state1.3),
        (state0.0, state0.2, state0.3),
        "主高亮器状态不变"
    );

    // ② 版本变（编辑）后主缓存/快照均过期：不得复用旧色，临时兜底输出新文本颜色。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(0, 20)));
    let old_row0 = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_line_styles(window, 0))
    });
    let old_line = lines[0].clone();
    let new_line = "// changed comment line";
    lines[0] = new_line.to_string();
    let new_text = lines.join("\n");
    let truth_new = long_hl_reference_styles(&new_text, 0, 0, Some("rust"), false);
    let (state0, sticky_new, reuse0, state1, reuse1) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.apply_replaces(&[(0..old_line.len(), new_line.to_string())]);
            e.test_clear_sticky_hl_cache();
            let s0 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            let sticky = e.test_sticky_row_styles(0);
            let s1 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            (s0, sticky, s0.4, s1, s1.4)
        })
    });
    assert_ne!(
        sticky_new, old_row0,
        "版本变后不得复用旧版本行颜色（旧色残留即红）"
    );
    assert_eq!(
        sticky_new, truth_new[0],
        "版本变后临时兜底应解析新文本并与 fresh 一致"
    );
    assert_eq!(reuse1.0, reuse0.0, "版本变后主缓存不得命中");
    assert_eq!(reuse1.1, reuse0.1, "版本变后快照不得命中");
    assert_eq!(reuse1.2 - reuse0.2, 1, "版本变后应走临时兜底解析");
    assert_eq!(state1.1, state0.1, "版本变临时兜底不得计入主 parse");
    assert_eq!(
        (state1.0, state1.2, state1.3),
        (state0.0, state0.2, state0.3),
        "版本变失败复用不得改主高亮器状态"
    );
}

// ---------------------------------------------------------------------------
// P1-B 评审修复回归（MINOR2 / MINOR3 / NIT）
// ---------------------------------------------------------------------------

/// 评审 MINOR2：Partial 帧先由 Sticky 缓存了同版本旧色（旧锚点把注释续行当代码），
/// 下一帧顶部补齐修正主缓存后必须清 Sticky 缓存；再取钉头样式应走主缓存新修订并与
/// 正文同行一致（旧实现 StickyHlCache 同键同修订命中旧色 → 与正文分叉）。
#[gpui::test]
fn sticky_clears_cached_style_after_partial_top_fill_correction(cx: &mut TestAppContext) {
    // 恢复预算：顶部过扫前缀 256 行/64KiB、总范围 160 行/128KiB；仍用近顶部窗口
    // [2,12]（前缀 [0,4]=5 行、总范围 [0,12]=13 行）保持夹具紧凑；注释起点放新回看区
    // 行 2（旧锚点 base=4 看不到，行 4 被当代码）。
    let mut lines: Vec<String> = Vec::new();
    for i in 0..60 {
        if i == 2 {
            lines.push("/* comment start".to_string());
        } else if i == 11 {
            lines.push("*/".to_string());
        } else if (3..=10).contains(&i) {
            lines.push(format!("let hidden_{i}: u32 = {i};"));
        } else {
            lines.push(format!("let top_{i}: u32 = {i}; // c{i}"));
        }
    }
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    // 旧锚点 base=20−16=4：行 4 在旧缓存中被当作代码着色（非空）。
    let _ = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 20, 30))
    });
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_clear_sticky_hl_cache()));

    // ① 钉头先走主缓存（零匹配/快照复用，主命中 +1）并拿到「旧色」。
    let (stats0, old_sticky) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            let s0 = e.test_sticky_reuse_stats();
            let st = e.test_sticky_row_styles(4);
            (s0, st)
        })
    });
    let stats1 = cx.update(|_, cx| ed.read(cx).test_sticky_reuse_stats());
    assert!(!old_sticky.is_empty(), "旧锚点把注释体内行当代码：旧钉头样式非空");
    assert_eq!(stats1.0, stats0.0 + 1, "首次钉头应为主缓存命中");
    assert_eq!(stats1.1, stats0.1, "首次钉头不应走快照");
    assert_eq!(stats1.2, stats0.2, "首次钉头不应走临时兜底");

    // ② 第一帧 Partial（lo=2 < base=4，可见 [6,12] 已覆盖）：缺口 [2,4) 只留 None，
    //    并登记下一帧补齐；钉头仍返回 Sticky 缓存旧色（不触发重算）。
    let rows1 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 12, 6)
        })
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
            .is_some_and(|(lo, hi, _)| lo == 2 && hi == 12),
        "Partial 帧应登记顶部补齐"
    );
    for i in 0..2 {
        assert!(rows1[i].1.is_empty(), "缺口行 {} 应为空样式占位", 2 + i);
    }
    let (sticky_before_fill, stats2) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            let st = e.test_sticky_row_styles(4);
            (st, e.test_sticky_reuse_stats())
        })
    });
    assert_eq!(sticky_before_fill, old_sticky, "补齐前钉头仍是旧色");
    assert_eq!(stats2, stats1, "Sticky 缓存命中不得再走主/快照/兜底");

    // ③ 第二帧同窗口：有界补齐（总范围 13 行 ≤160 行/128KiB 总预算）发现上下文失配 →
    //    有界重锚修正主缓存（同版本旧修订/旧色被新修订替换）→ 清 Sticky 缓存。
    //    正文行 4 变为新样式。
    let rows2 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 12, 6)
        })
    });
    let body_row = rows2[4 - 2].1.clone();
    assert_eq!(2 + 2, 4);
    assert_ne!(body_row, old_sticky, "补齐修正后正文 4 行不应仍是旧色");
    let (new_sticky, stats3) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            let st = e.test_sticky_row_styles(4);
            (st, e.test_sticky_reuse_stats())
        })
    });
    assert_eq!(
        new_sticky, body_row,
        "补齐修正后钉头必须与正文同行一致（Sticky 缓存未清会残留同版本旧色）"
    );
    assert_eq!(
        stats3.0,
        stats2.0 + 1,
        "补齐后钉头应重新走主缓存（旧实现命中 Sticky 缓存不重算）"
    );
    assert_eq!(stats3.1, stats2.1, "补齐后不应走快照");
    assert_eq!(stats3.2, stats2.2, "补齐后不应走临时兜底");
}

/// 回归（真机窗口形态）：普通大窗口（~3 屏 105 行）上滚小缺口且上下文一致时，
/// top-fill 只按实际前缀 `[new_base, base]`（回看 16+缺口 8+边界 1=25 行）走
/// `TOP_FILL_PREFIX_BUDGET_*`（256 行/64KiB），第二帧应前插 `Filled` 并只解析前缀 25 行。
/// 恢复后的总范围 `[new_base, hi]`=121 行虽在 EXTEND 160 行/128KiB 总预算内，本测仍锁
/// 「前缀快道收敛、不整窗重解析」：若误走失配重锚/整窗解析（parse 105+ 或 reparse+1）
/// → 断言红。
#[gpui::test]
fn upscroll_top_overscan_large_window_small_gap_prepends_filled(cx: &mut TestAppContext) {
    let text: String = (0..260)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    // 预热 [60,180] → base=44，覆盖 44..=180。
    let warm = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 60, 180))
    });
    assert_eq!(warm.len(), 121);
    let version = cx.update(|_, cx| ed.read(cx).test_buffer_version());
    let (rep0, parse0, base0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(base0, 44, "预热窗口 [60,180] 锚点应为 60−16=44");

    // 第一帧上滚小缺口：lo=36 < base=44，可见 [60,140] 覆盖 → Partial（缺口 36..44 留空）。
    let rows1 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 36, 140, 60)
        })
    });
    assert_eq!(rows1.len(), 105);
    for i in 0..8 {
        assert!(rows1[i].1.is_empty(), "顶部缺口行 {} 首帧应为占位空样式", 36 + i);
    }
    assert!(!rows1[60 - 36].1.is_empty(), "可见行 60 应有旧缓存真色");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()),
        Some((36, 140, version)),
        "Partial 帧应登记顶部补齐"
    );
    let (rep1, parse1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
        )
    });
    assert_eq!((rep1, parse1), (rep0, parse0), "Partial 首帧零解析");

    // 第二帧同窗口：上下文一致，只解析前缀+边界 25 行（≤ 前缀预算 256 行/64KiB）→
    // 前插 Filled；总范围 121 行虽也在恢复后的 EXTEND 160/128KiB 内，但不得整窗重解析。
    let rows2 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 36, 140, 60)
        })
    });
    let (rep2, parse2, base2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(base2, 20, "前插后 base 应前移到 lo−16=20");
    assert_eq!(rep2, rep0, "一致前缀前插不得 full_reparse（回落失配重锚/整窗重解析均红）");
    assert_eq!(
        parse2 - parse1,
        44 - 20 + 1,
        "只解析前缀+边界行（25 行，含回看16+缺口8+边界），不得解析总窗 121 行"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "补齐后清 pending"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "前插成功不得记录 denied"
    );
    assert!(
        rows2.iter().all(|(_, styles)| !styles.is_empty()),
        "补齐后整窗（含原缺口与可见区）均应有真语法色"
    );
}

/// 评审 MINOR3：顶部过扫前缀临时判定失配且总范围超预算时显式 `BudgetDenied`
/// （前缀解析有界、不 full_reparse、主状态不变）并记录 no-retry，同窗同版本后续帧
/// 不得再尝试；窗口变化后清除登记并可重试成功（总预算内失配允许有界重锚）；可见行
/// 进入缺口时可见性计划落回 `Deferred`（不被永久 Partial 占位）。
#[gpui::test]
fn upscroll_top_overscan_budget_denied_no_retry_and_window_change_retries(
    cx: &mut TestAppContext,
) {
    // 短行夹具：行 2 块注释起点位于新回看区，使前缀边界 `(style,save)` 与旧缓存失配；
    // 窗口 [2,200]：前缀 [new_base=0, base=4]=5 行（≪前缀预算 256 行/64KiB，可临时解析
    // 判定），总范围 0..=200=201 行 > EXTEND 160 行 → 失配重锚超总预算，触发 BudgetDenied。
    let mut lines: Vec<String> = (0..220)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}"))
        .collect();
    lines[2] = "/* comment start".to_string();
    lines[15] = "*/".to_string();
    let text = lines.join("\n");
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    // 预热 [20,200] → base=4，缓存覆盖 4..=200。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(20, 200)));
    let version = cx.update(|_, cx| ed.read(cx).test_buffer_version());
    let (rep0, parse0, base0) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(base0, 4, "预热窗口 [20,200] 锚点应为 20−16");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "预热后无 pending"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "预热后无 denied"
    );

    // ① 第一帧 Partial：lo=2 < base=4，可见 [6,200] 已覆盖 → 顶部缺口 [2,4) 留 None，
    //    登记下一帧补齐（零解析）。
    let rows1 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 200, 6)
        })
    });
    let (rep1, parse1, base1) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!((rep1, parse1, base1), (rep0, parse0, base0), "Partial 帧零解析/不改锚点");
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
            == Some((2, 200, version)),
        "Partial 帧应登记 (2,200,version) 补齐"
    );
    assert!(cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none());
    assert_eq!(rows1.len(), 199);
    for i in 0..2 {
        assert!(rows1[i].1.is_empty(), "缺口行 {} 应为空样式占位", 2 + i);
    }
    assert!(!rows1[4].1.is_empty(), "可见行 6 应有已覆盖样式");
    let rows1_visible = rows1[4].1.clone();

    // ② 第二帧同窗口：前缀 [new_base=0, base=4]（5 行含边界）在前缀预算内临时解析并
    //    发现失配，但总范围 [0,200] = 201 行 > EXTEND 160 → 必须 BudgetDenied：仅前缀
    //    临时解析（≤前缀预算、丢弃）、零 full_reparse、base 不变、不写 pending、denied 登记。
    let rows2 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 200, 6)
        })
    });
    let (rep2, parse2, base2) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    let prefix_rows = 4 - 0 + 1;
    assert_eq!(rep2, rep1, "BudgetDenied 不得 full_reparse");
    assert_eq!(base2, base1, "BudgetDenied 不得改 base");
    assert_eq!(
        parse2 - parse1,
        prefix_rows,
        "BudgetDenied 只允许临时解析前缀边界行（{prefix_rows} 行，受前缀预算；不得解析总窗 201 行）"
    );
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()),
        Some((2, 200, version)),
        "应记录 no-retry 登记"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "BudgetDenied 不得再写 pending（否则每帧预约 RAF 空转）"
    );
    assert!(rows2[0].1.is_empty(), "缺口仍为空样式占位");
    assert_eq!(rows2[4].1, rows1_visible, "已覆盖可见行样式稳定");

    // ③ 第三帧同窗口同版本：denied 命中 → 不再尝试解析、不再预约；状态/样式稳定。
    let rows3 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 2, 200, 6)
        })
    });
    let (rep3, parse3, base3) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!((rep3, parse3, base3), (rep2, parse2, base2), "no-retry 帧不得再解析");
    assert_eq!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()),
        Some((2, 200, version)),
        "同窗同版本 denied 保持"
    );
    assert!(cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none());
    assert!(rows3[0].1.is_empty());
    assert_eq!(rows3[4].1, rows1_visible);

    // ④ 可见性计划：可见行进入顶部缺口（visible_lo=0 < base=4）→ Deferred。
    let acc = cx.update(|_, cx| {
        ed.update(cx, |e, _| e.test_hl_accept_visible(0, 2, 0))
    });
    assert_eq!(
        acc,
        crate::editor::highlight::VisibleAccept::Deferred,
        "可见行进入顶部缺口必须落回 Deferred，不得永久 Partial 占位可见行"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_highlighter_pending())
            .is_some_and(|(lo, hi, lb)| lo == 0 && hi == 2 && lb == 16),
        "Deferred 应登记高亮器回退待对齐窗口（lo=0, hi=2, lookback=16）"
    );

    // ⑤ 窗口变化 [0,10]（总范围 [0,10] = 11 行 ≤160 行/128KiB，总预算内）：
    //    denied 自动清除并可重试；第一帧 Partial，第二帧前缀失配但总窗在预算内 →
    //    允许一次有界重锚并补齐成功。
    let rows4 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 0, 10, 4)
        })
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "窗口变化应清除旧窗口 denied 登记"
    );
    assert_eq!(rows4.len(), 11);
    for i in 0..4 {
        assert!(rows4[i].1.is_empty(), "新窗口第一帧缺口行 {} 仍为空", i);
    }
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending())
            == Some((0, 10, version)),
        "新窗口 Partial 应重新登记补齐"
    );
    let (rep4, parse4, base4) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!((rep4, parse4, base4), (rep3, parse3, base3), "新窗口第一帧零解析");

    let rows5 = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 0, 10, 4)
        })
    });
    let (rep5, parse5, base5) = cx.update(|_, cx| {
        let e = ed.read(cx);
        (
            e.test_highlighter_reparse_count(),
            e.test_highlighter_parse_count(),
            e.test_highlighter_base(),
        )
    });
    assert_eq!(base5, 0, "新窗口补齐后 base 前移到 lo−16 饱和为 0");
    assert_eq!(
        rep5,
        rep4 + 1,
        "失配且总范围 11≤160：允许一次有界 full_reparse（超总预算才拒绝）"
    );
    assert_eq!(
        parse5 - parse4,
        16,
        "前缀临时解析 5 行 + 总预算内重锚 11 行 = 16 行，实际 +{}",
        parse5 - parse4
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "补齐后清 pending"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "补齐后无 denied"
    );
    // 行 0..=2 在块注释外/起始行，应有真色；注释内部续行在 syntect 下可为空样式
    // （与 fresh oracle 同口径，核心 `upscroll_top_fill_detects_context_mismatch` 已锁对拍）。
    assert!(
        !rows5[0].1.is_empty() && !rows5[1].1.is_empty() && !rows5[2].1.is_empty(),
        "补齐后非注释行/注释起始行应有真语法色"
    );
}

/// 评审 NIT：顶部过扫补齐预约必须随编辑（版本变化）与语言切换失效，防止旧版本/旧语法
/// 登记跨状态残留。
#[gpui::test]
fn top_fill_pending_cleared_on_edit_and_language_switch(cx: &mut TestAppContext) {
    let text: String = (0..1_000)
        .map(|i| format!("let v{i}: u32 = {i}; // c{i}\n"))
        .collect();
    let (host, cx) = open(cx, &text);
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("rust")));
    });
    settle(cx);
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_invalidate_highlighter()));
    let _ = cx.update(|window, cx| {
        ed.update(cx, |e, _| e.test_build_rows_snapshot(window, 400, 500))
    });
    let _ = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 380, 480, 410)
        })
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_some(),
        "Partial 后应存在顶部补齐登记"
    );

    // 单点编辑 → 版本推进，pending/denied 必须作废。
    cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            e.apply_replaces(&[(0..0, "// edited head\n".to_string())]);
        })
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "编辑推进版本后顶部补齐 pending 必须清除"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "编辑推进版本后 denied 必须清除"
    );

    // 重新制造 pending，再切换语言（模式/语法切换）→ 必须清除。
    cx.update(|_, cx| ed.update(cx, |e, _| e.test_warm_highlight_rows(400, 500)));
    let _ = cx.update(|window, cx| {
        ed.update(cx, |e, _| {
            e.test_build_rows_window_unwarmed(window, 380, 480, 410)
        })
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_some(),
        "再次 Partial 后应有补齐登记"
    );
    cx.update(|_, cx| {
        ed.update(cx, |e, _| e.set_language(Some("json")));
    });
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_pending()).is_none(),
        "语言/模式切换后 pending 必须清除"
    );
    assert!(
        cx.update(|_, cx| ed.read(cx).test_hl_top_fill_denied()).is_none(),
        "语言/模式切换后 denied 必须清除"
    );
}

/// 评审 NIT：Long 行未就绪时 Sticky 走空样式/背景路径兜底，不得同步解析主高亮器，
/// 也不得记入主缓存/快照/临时高亮器复用统计。
#[gpui::test]
fn sticky_long_row_falls_back_without_sync_parse(cx: &mut TestAppContext) {
    let text = long_hl_js_fixture(8192);
    let (host, cx) = open_long_hl_fixture(cx, &text, Some("javascript"));
    let ed = cx.update(|_, cx| host.read(cx).ed.clone());
    let (state0, sticky, reuse0, state1, reuse1) = cx.update(|_, cx| {
        ed.update(cx, |e, _| {
            let s0 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            let st = e.test_sticky_row_styles(1);
            let s1 = (
                e.test_highlighter_reparse_count(),
                e.test_highlighter_parse_count(),
                e.test_highlighter_base(),
                e.test_highlighter_pending(),
                e.test_sticky_reuse_stats(),
            );
            (s0, st, s0.4, s1, s1.4)
        })
    });
    assert!(sticky.is_empty(), "Long 行未就绪应空样式占位（后台路径）");
    assert_eq!(reuse1, reuse0, "Long 兜底不得走主/快照/临时高亮器统计");
    assert_eq!(
        (state1.0, state1.1, state1.2, state1.3),
        (state0.0, state0.1, state0.2, state0.3),
        "Long 兜底不得同步解析/改动主高亮器状态"
    );
}
