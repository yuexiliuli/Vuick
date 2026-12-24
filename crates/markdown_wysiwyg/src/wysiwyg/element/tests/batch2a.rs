// batch2A-1 回归：WyEditor 公开编辑 API（paste_text：只读拒绝 / 选区替换 / CRLF /
// 图片与数学编辑卡路由）。

#[gpui::test]
fn paste_text_readonly_rejects_and_selection_replaces(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("hello world"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, ecx| {
            e.set_editable(false);
            assert!(
                !e.paste_text(window, "X", ecx),
                "只读（不可编辑）时 paste_text 必须拒绝并返回 false"
            );
            assert_eq!(e.content(), "hello world", "只读拒绝不得改动文档");

            e.set_editable(true);
            e.sel_anchor = Some(0);
            e.caret = 5;
            assert!(
                e.paste_text(window, "HI", ecx),
                "有选区时替换应实际消费并返回 true"
            );
            assert_eq!(e.content(), "HI world", "选区 [0,5) 应被替换为 HI");
        });
    });
}

#[gpui::test]
fn paste_text_normalizes_crlf_and_empty_noop_returns_false(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text("a"));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    vcx.update(|window, cx: &mut App| {
        let ed = host.read(cx).ed.clone();
        ed.update(cx, |e, ecx| {
            e.set_caret(1);
            assert!(
                e.paste_text(window, "b\r\nc\rd", ecx),
                "非空文本应消费并返回 true"
            );
            assert_eq!(
                e.content(),
                "ab\nc\nd",
                "CRLF/CR 粘贴文本应归一化为 LF"
            );
            assert!(
                !e.paste_text(window, "", ecx),
                "空文本且无选区时应返回 false（未实际消费）"
            );
            assert_eq!(e.content(), "ab\nc\nd", "空粘贴不得改动文档");
        });
    });
}

#[gpui::test]
fn paste_text_routes_into_focused_image_edit_card(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| {
            WyEditor::new(window, cx).with_text("![pic desc](http://ex.com/pic.png)\n")
        });
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, ecx| {
            e.open_image_edit(
                crate::markdown::wysiwyg::ImageEditTarget::Block { src_line: 0 },
                window,
                ecx,
            );
        });
    });
    vcx.update(|window, cx: &mut App| {
        let link = ed.read(cx).image_edit_link_input().expect("链接输入框");
        let fh = link.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        link.update(cx, |s, scx| {
            use gpui::EntityInputHandler as _;
            s.set_selected_text_range(10..10, window, scx);
        });
        assert!(
            ed.read(cx).image_edit_input_focused(window, cx),
            "链接框应已聚焦"
        );
        ed.update(cx, |e, ecx| {
            assert!(
                e.paste_text(window, "XY", ecx),
                "图片卡聚焦时 paste_text 应路由到卡片输入框并返回 true"
            );
        });
    });
    let (link_val, content) = vcx.update(|_w, cx| {
        (
            ed.read(cx)
                .image_edit_link_input()
                .expect("链接输入框")
                .read(cx)
                .value()
                .to_string(),
            ed.read(cx).content().to_string(),
        )
    });
    assert_eq!(link_val, "http://ex.XYcom/pic.png", "粘贴应落在链接框光标处");
    assert_eq!(
        content,
        "![pic desc](http://ex.com/pic.png)\n",
        "卡片路由后不得误改文档正文"
    );
}

#[gpui::test]
fn paste_text_routes_into_focused_math_edit_card(cx: &mut TestAppContext) {
    use gpui::App;
    cx.update(crate::test_support::bind_local_keymaps);
    let text = "para one\n$$\nF(a)\n$$\n尾\n";
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        WyHost { ed }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.update(|window, cx: &mut App| {
        ed.update(cx, |e, ecx| e.open_math_edit(1, window, ecx));
    });
    vcx.update(|window, cx: &mut App| {
        let input = ed.read(cx).math_edit_input().expect("数学卡输入区");
        let fh = input.read(cx).focus_handle();
        window.focus(&fh, cx);
        input.update(cx, |i, _| i.set_caret_to(4));
        ed.update(cx, |e, ecx| {
            assert!(
                e.paste_text(window, "XY", ecx),
                "数学卡聚焦时 paste_text 应路由到卡片输入区并返回 true"
            );
        });
    });
    let (input_text, content) = vcx.update(|_w, cx| {
        (
            ed.read(cx)
                .math_edit_input()
                .expect("数学卡输入区")
                .read(cx)
                .text_string(),
            ed.read(cx).content().to_string(),
        )
    });
    assert_eq!(input_text, "F(a)XY", "粘贴应落在数学卡输入区光标处（末尾插入）");
    assert!(
        content.contains("$$\nF(a)XY\n$$"),
        "数学卡写回应落在公式块内：{content:?}"
    );
}
