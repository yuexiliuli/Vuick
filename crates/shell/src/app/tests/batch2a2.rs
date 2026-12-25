// batch2A-2 回归：可见 WyEditor 面的粘贴/编辑动作、查找/跳转分发、侧栏搜索缓存与命中跳转、目录刷新与跳转。

use crate::actions::{Copy, Cut, Find, FindNext, FindPrev, GoToLine};
use shell_scan::SidebarSearchSurface;

fn b2a2_open(
    app: &Entity<EditorApp>,
    cx: &mut VisualTestContext,
    tag: &str,
    ext: &str,
    body: &str,
) -> (std::path::PathBuf, usize) {
    let p = b2a_temp(tag, ext);
    std::fs::write(&p, body).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    (p, idx)
}

fn b2a2_dispatch_edit(
    app: &Entity<EditorApp>,
    cx: &mut VisualTestContext,
    action: Box<dyn gpui::Action>,
) {
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            EditorApp::dispatch_editor_action(app, window, cx, action);
        });
    });
    b2a_settle(cx, 2);
}

fn b2a2_clear_folder(app: &Entity<EditorApp>, cx: &mut VisualTestContext) {
    cx.update(|_w, cx| {
        app.update(cx, |a, _cx| {
            a.sidebar.files.set_root(None);
        });
    });
}

fn b2a2_open_search(app: &Entity<EditorApp>, cx: &mut VisualTestContext) {
    cx.update(|_w, cx| {
        app.update(cx, |app, cx| {
            app.toggle_sidebar_view(crate::app::sidebar::SidebarView::Search, cx);
        });
    });
    b2a_settle(cx, 4);
}

fn b2a2_open_toc(app: &Entity<EditorApp>, cx: &mut VisualTestContext) {
    cx.update(|_w, cx| {
        app.update(cx, |app, cx| {
            app.toggle_sidebar_view(crate::app::sidebar::SidebarView::Toc, cx);
        });
    });
    b2a_settle(cx, 4);
}

fn b2a2_set_search(app: &Entity<EditorApp>, cx: &mut VisualTestContext, q: &str) {
    cx.update(|window, cx| {
        let input = app.read(cx).search_state(cx);
        input.update(cx, |s, cx| s.set_value(q, window, cx));
    });
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    b2a_settle(cx, 5);
    cx.run_until_parked();
}

fn b2a2_surface_is_wy(
    app: &Entity<EditorApp>,
    cx: &mut VisualTestContext,
    role: shell_core::model::WySurfaceRole,
    editable: bool,
) -> bool {
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let tab = &m.tabs[m.active_tab];
        matches!(
            tab.active_text_surface(&*cx),
            shell_core::model::ActiveTextSurface::WyEditor(v)
                if v.role == role && v.editable == editable
        )
    })
}

#[gpui::test]
async fn live2_paste_and_edit_actions_route_to_visible_wy(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let initial = "# 标题\n\n正文行。\n";
    let (p, idx) = b2a2_open(&app, cx, "live-actions", "md", initial);
    let (live, source_text0, source_ver0, live_text0, source_ro) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live2.clone().expect("默认 md 应进入 live2"),
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
            t.live2.as_ref().unwrap().read(cx).text().to_string(),
            t.payload.editor.read(cx).is_readonly(),
        )
    });
    assert!(
        b2a2_surface_is_wy(
            &app,
            cx,
            shell_core::model::WySurfaceRole::Live,
            true
        ),
        "默认 md 活动文本面应为可编辑 WyEditor(Live)"
    );
    assert!(source_ro, "live 期间隐藏源码应只读");
    assert_eq!(live_text0, initial, "live2 初始文本应与文件内容一致");

    // 1) 粘贴：CRLF 归一化后只落可见 live2，隐藏源码文本/版本不变。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "LIVE_PASTE\r\nSECOND".to_string(),
    ));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    b2a_settle(cx, 2);
    let (live_text1, source_text1, source_ver1) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live2.as_ref().unwrap().read(cx).text().to_string(),
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
        )
    });
    assert!(
        live_text1.contains("LIVE_PASTE\nSECOND"),
        "live2 粘贴应收到归一化文本：{live_text1:?}"
    );
    assert!(!live_text1.contains('\r'), "live2 粘贴不得保留 CR");
    assert_eq!(source_text1, source_text0, "live2 粘贴不得写隐藏源码");
    assert_eq!(source_ver1, source_ver0, "live2 粘贴不得推进隐藏源码版本");

    // 2) 菜单/命令编辑动作：Undo/Redo 作用于 live2。
    b2a2_dispatch_edit(&app, cx, Box::new(Undo));
    let live_undo = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .as_ref()
            .unwrap()
            .read(cx)
            .text()
            .to_string()
    });
    assert!(
        !live_undo.contains("LIVE_PASTE"),
        "Undo 应撤销 live2 粘贴：{live_undo:?}"
    );
    b2a2_dispatch_edit(&app, cx, Box::new(Redo));
    let live_redo = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .as_ref()
            .unwrap()
            .read(cx)
            .text()
            .to_string()
    });
    assert!(
        live_redo.contains("LIVE_PASTE\nSECOND"),
        "Redo 应恢复 live2 粘贴：{live_redo:?}"
    );

    // 3) SelectAll + Copy/Cut 作用于 live2，剪贴板内容来自可见 Wy，隐藏源码仍不变。
    b2a2_dispatch_edit(&app, cx, Box::new(SelectAll));
    b2a2_dispatch_edit(&app, cx, Box::new(Copy));
    let clip_live = cx.update(|_w, cx| {
        cx.read_from_clipboard().and_then(|i| i.text())
    });
    assert_eq!(
        clip_live.as_deref(),
        Some(live_redo.as_str()),
        "live2 SelectAll+Copy 应复制可见 live2 全文"
    );
    b2a2_dispatch_edit(&app, cx, Box::new(Cut));
    let (live_cut, source_text2, source_ver2) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live2.as_ref().unwrap().read(cx).text().to_string(),
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
        )
    });
    assert!(live_cut.is_empty(), "Cut 应清空 live2 选区（全选）");
    assert_eq!(source_text2, source_text0, "live2 Cut 不得写隐藏源码");
    assert_eq!(source_ver2, source_ver0, "live2 Cut 不得推进隐藏源码版本");
    let live_text_sync = cx.update(|_, cx| live.read(cx).text().to_string());
    assert_eq!(live_text_sync, live_cut, "live2 实体同步可见");

    // 4) 源码选项卡回归：普通 .txt 粘贴与编辑动作仍走源码编辑器。
    let (tp, _txt_idx) = b2a2_open(&app, cx, "source-actions", "txt", "source base\n");
    let source_editable = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        matches!(
            m.tabs[m.active_tab].active_text_surface(&*cx),
            shell_core::model::ActiveTextSurface::SourceEditor {
                editable: true,
                frozen: false,
                ..
            }
        )
    });
    assert!(source_editable, ".txt 活动面应为可编辑 SourceEditor");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "SRC_PASTE\r\nNEXT".to_string(),
    ));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    b2a_settle(cx, 2);
    let src_full = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[m.active_tab].payload.editor.read(cx).value()
    });
    assert!(
        src_full.contains("SRC_PASTE\nNEXT"),
        "源码选项卡粘贴应成功且 LF 归一化：{src_full:?}"
    );
    assert!(!src_full.contains('\r'), "源码粘贴不得含 CR");
    b2a2_dispatch_edit(&app, cx, Box::new(SelectAll));
    b2a2_dispatch_edit(&app, cx, Box::new(Copy));
    let clip_src = cx.update(|_w, cx| {
        cx.read_from_clipboard().and_then(|i| i.text())
    });
    assert_eq!(
        clip_src.as_deref(),
        Some(src_full.as_str()),
        "源码选项卡 SelectAll+Copy 应复制源码全文"
    );
    b2a2_dispatch_edit(&app, cx, Box::new(Cut));
    let src_cut = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[m.active_tab].payload.editor.read(cx).value()
    });
    assert!(src_cut.is_empty(), "源码选项卡 Cut 全选应清空源码");
    b2a2_dispatch_edit(&app, cx, Box::new(Undo));
    let src_undo = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[m.active_tab].payload.editor.read(cx).value()
    });
    assert_eq!(src_undo, src_full, "源码选项卡 Undo 应恢复 Cut 前全文");

    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&tp);
}

/// 缺陷回归（真机 GUI 评审）：live2 中点击编辑区后走菜单 Edit→Paste（palette/根
/// `PasteNormalized` 同一入口 `paste_normalized`）成功插入后，必须把焦点归还可见
/// `WyEditor` 主焦点句柄（与菜单 Undo/Redo 聚焦路径一致）；否则后续直接键入/Ctrl+A/C/V
/// 全落空（未聚焦 live2，仍读旧内容/哨兵）。同时验证归一化、选区替换与源码面不回归。
#[gpui::test]
async fn wysiwyg_live_menu_paste_restores_editor_focus_and_keyboard_editing(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let initial = "# 标题\n\n正文行。\n";
    let (p, idx) = b2a2_open(&app, cx, "menu-paste-focus", "md", initial);
    let (live, source_fh) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live2.clone().expect("默认 md 应进入 live2"),
            gpui::Focusable::focus_handle(t.payload.editor.read(cx), cx),
        )
    });
    // 光标置 live2 末尾；模拟菜单点击前焦点不在可见 WyEditor（被其它面/菜单持有）。
    cx.update(|window, cx| {
        live.update(cx, |wy, _| {
            let end = wy.len();
            wy.set_caret(end);
        });
        window.focus(&source_fh, cx);
        let _ = window.draw(cx);
    });
    b2a_settle(cx, 2);
    let (live_fh, focused_before) = cx.update(|window, cx| {
        let fh = gpui::Focusable::focus_handle(live.read(cx), cx);
        (fh.clone(), window.focused(cx).as_ref() == Some(&fh))
    });
    assert!(!focused_before, "脚手架：粘贴前焦点不应在 live2");

    // 菜单 Edit→Paste（palette/根 PasteNormalized 同一入口）→ 归一化粘贴落 live2。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "MENU_PASTE\r\nNEXT".to_string(),
    ));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
        let _ = window.draw(cx);
    });
    b2a_settle(cx, 2);
    let (text_after_paste, focused_after_paste) = cx.update(|window, cx| {
        (
            live.read(cx).text().to_string(),
            window.focused(cx).as_ref() == Some(&live_fh),
        )
    });
    assert!(
        text_after_paste.contains("MENU_PASTE\nNEXT") && !text_after_paste.contains('\r'),
        "菜单 PasteNormalized 应把归一化文本插入 live2：{text_after_paste:?}"
    );
    assert!(
        focused_after_paste,
        "粘贴成功后焦点应回到 live2 主焦点句柄（修复前仍留在旧焦点）"
    );

    // 后续直接键入（无需再点击编辑区）落到 live2。
    let wh = cx.windows().first().copied().expect("窗口句柄");
    cx.simulate_input("Z");
    b2a_settle(cx, 2);
    let text_after_type = cx.update(|_, cx| live.read(cx).text().to_string());
    assert!(
        text_after_type.contains("MENU_PASTE\nNEXTZ"),
        "焦点恢复后直接键入应作用于 live2：{text_after_type:?}"
    );

    // Ctrl+A / Ctrl+C 作用于 live2：剪贴板应为 live2 可见全文（不是旧内容/隐藏源码）。
    cx.dispatch_keystroke(wh, gpui::Keystroke::parse("ctrl-a").unwrap());
    cx.dispatch_keystroke(wh, gpui::Keystroke::parse("ctrl-c").unwrap());
    b2a_settle(cx, 2);
    let (clip_after_copy, focused_after_copy) = cx.update(|window, cx| {
        (
            cx.read_from_clipboard().and_then(|i| i.text()),
            window.focused(cx).as_ref() == Some(&live_fh),
        )
    });
    assert_eq!(
        clip_after_copy.as_deref(),
        Some(text_after_type.as_str()),
        "焦点恢复后 Ctrl+A/C 应复制 live2 全文"
    );
    assert!(focused_after_copy, "Ctrl+A/C 后焦点应仍留在 live2");

    // Ctrl+V 键绑定也应作用于 live2（全选态替换为剪贴板内容）。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("CTRL_V_INSERT".to_string()));
    cx.dispatch_keystroke(wh, gpui::Keystroke::parse("ctrl-v").unwrap());
    b2a_settle(cx, 2);
    let text_after_ctrl_v = cx.update(|_, cx| live.read(cx).text().to_string());
    assert_eq!(
        text_after_ctrl_v, "CTRL_V_INSERT",
        "焦点恢复后 Ctrl+V 应作用于 live2"
    );

    // 源码面保持原行为：.txt 选项卡粘贴仍走源码编辑区（回归保护）。
    let (tp, txt_idx) = b2a2_open(&app, cx, "menu-paste-source", "txt", "source base\n");
    let source_ed = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[txt_idx].payload.editor.clone()
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("SRC_INS".to_string()));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    b2a_settle(cx, 2);
    let src_text = cx.update(|_, cx| source_ed.read(cx).value().to_string());
    assert!(
        src_text.contains("SRC_INS"),
        "源码选项卡粘贴仍应走源码编辑区：{src_text:?}"
    );

    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&tp);
}

#[gpui::test]
async fn readonly_wy_paste_and_edit_actions_are_noop(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let (p, idx) = b2a2_open(&app, cx, "readonly-wy-actions", "md", "原始内容\n第二行\n");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b2a_settle(cx, 8);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_fullscreen(window, cx));
    });
    b2a_settle(cx, 4);

    assert!(
        b2a2_surface_is_wy(
            &app,
            cx,
            shell_core::model::WySurfaceRole::PreviewReadonly,
            false
        ),
        "全屏预览活动面应为只读 WyEditor(PreviewReadonly)"
    );
    let (md_wy, wy_text0, source_text0, source_ver0) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.payload.md_wy.clone().expect("全屏预览应有 md_wy");
        (
            wy.clone(),
            wy.read(cx).text().to_string(),
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
        )
    });
    let assert_unchanged = |cx: &mut VisualTestContext, tag: &str| {
        let (wy_text, src_text, src_ver) = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                md_wy.read(cx).text().to_string(),
                t.payload.editor.read(cx).value(),
                t.payload.editor.read(cx).version(),
            )
        });
        assert_eq!(wy_text, wy_text0, "{tag}: 只读 Wy 文本不应变化");
        assert_eq!(src_text, source_text0, "{tag}: 隐藏源码文本不应变化");
        assert_eq!(src_ver, source_ver0, "{tag}: 隐藏源码版本不应变化");
    };

    cx.write_to_clipboard(gpui::ClipboardItem::new_string("RO_PASTE".to_string()));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    b2a_settle(cx, 2);
    assert_unchanged(cx, "只读 Wy 粘贴");

    for (action, tag) in [
        (Box::new(Undo) as Box<dyn gpui::Action>, "只读 Wy Undo"),
        (Box::new(Redo) as Box<dyn gpui::Action>, "只读 Wy Redo"),
        (Box::new(Cut) as Box<dyn gpui::Action>, "只读 Wy Cut"),
    ] {
        b2a2_dispatch_edit(&app, cx, action);
        assert_unchanged(cx, tag);
    }

    // 只读 Wy 允许 SelectAll + Copy（复制可见全文），但 Cut 仍是 no-op。
    b2a2_dispatch_edit(&app, cx, Box::new(SelectAll));
    b2a2_dispatch_edit(&app, cx, Box::new(Copy));
    let clip_ro = cx.update(|_w, cx| {
        cx.read_from_clipboard().and_then(|i| i.text())
    });
    assert_eq!(
        clip_ro.as_deref(),
        Some(wy_text0.as_str()),
        "只读 Wy SelectAll+Copy 应复制可见全文"
    );
    b2a2_dispatch_edit(&app, cx, Box::new(Cut));
    assert_unchanged(cx, "只读 Wy 全选后 Cut");

    let _ = std::fs::remove_file(&p);
}

#[gpui::test]
async fn wy_editor_find_goto_f3_toast_and_source_regression(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let body = "foo foo bar\nfoo baz\n";
    let (p, idx) = b2a2_open(&app, cx, "find-goto-wy", "md", body);
    assert!(
        b2a2_surface_is_wy(&app, cx, shell_core::model::WySurfaceRole::Live, true),
        "默认 md 应处于 live2"
    );
    let (source_text0, source_ver0) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
        )
    });

    // 先给隐藏源码植入一个既有 find 状态（模拟从源码态切到 live 后遗留的查询），
    // 用于证明 Wy 面上的 F3/Find 不会对隐藏源码开卡或步进。
    let source_ed = cx.update(|_, cx| {
        let a = app.read(cx);
        a.model.borrow().tabs[idx].payload.editor.clone()
    });
    cx.update(|window, cx| {
        source_ed.update(cx, |ed, ecx| ed.open_find(window, ecx));
    });
    b2a_settle(cx, 2);
    cx.update(|window, cx| {
        let input = source_ed.read(cx).test_find_input().cloned().unwrap();
        input.update(cx, |s, scx| s.set_value("foo", window, scx));
    });
    b2a_settle(cx, 2);
    cx.update(|window, cx| {
        source_ed.update(cx, |e, ecx| e.test_find_scan_now(window, ecx));
    });
    b2a_settle(cx, 2);
    let hidden_find0 = cx.update(|_, cx| {
        let e = source_ed.read(cx);
        (e.test_find_state().0, e.test_find_current_range())
    });
    assert_eq!(
        hidden_find0,
        (true, Some(0..3)),
        "脚手架：隐藏源码应已植入 find 状态"
    );
    cx.update(|window, cx| {
        let f = app.read(cx).editor_focus_handle(cx);
        window.focus(&f, cx);
    });
    b2a_settle(cx, 1);

    // live2 上 Ctrl+F / Ctrl+H / Ctrl+G：只 toast WYSIWYG 提示，不碰隐藏源码卡片。
    cx.dispatch_action(Find);
    cx.dispatch_action(crate::actions::FindReplace);
    b2a_settle(cx, 2);
    let (source_goto_open, toast_find, source_text1, source_ver1) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let ed = t.payload.editor.read(cx);
        (
            ed.test_goto_state().0,
            a.notifications
                .iter()
                .any(|n| n.message_str().contains("当前 WYSIWYG 模式暂不支持查找")),
            t.payload.editor.read(cx).value(),
            t.payload.editor.read(cx).version(),
        )
    });
    assert!(!source_goto_open, "Wy 面 Find 不应打开隐藏源码 goto");
    assert!(toast_find, "Wy 面 Ctrl+F 应 toast WYSIWYG 查找提示");
    assert_eq!(source_text1, source_text0, "Wy 面 Find 不得改隐藏源码");
    assert_eq!(source_ver1, source_ver0, "Wy 面 Find 不得改隐藏源码版本");

    cx.dispatch_action(GoToLine);
    b2a_settle(cx, 2);
    let (source_goto_open2, toast_goto) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let ed = m.tabs[idx].payload.editor.read(cx);
        (
            ed.test_goto_state().0,
            a.notifications
                .iter()
                .any(|n| n.message_str().contains("当前 WYSIWYG 模式暂不支持跳转行")),
        )
    });
    assert!(!source_goto_open2, "Wy 面 Ctrl+G 不应打开隐藏源码 goto 卡");
    assert!(toast_goto, "Wy 面 Ctrl+G 应 toast WYSIWYG 跳转行提示");

    // F3 / Shift+F3 在 Wy 面静默，不步进隐藏源码既有 find 状态。
    cx.dispatch_action(FindNext);
    cx.dispatch_action(FindPrev);
    b2a_settle(cx, 2);
    let hidden_find1 = cx.update(|_, cx| {
        let e = source_ed.read(cx);
        (e.test_find_state().0, e.test_find_current_range())
    });
    assert_eq!(
        hidden_find1, hidden_find0,
        "Wy 面 F3/Shift+F3 不得改动隐藏源码 find 状态"
    );
    // 再次 Find/FindReplace/GoToLine 同样不碰隐藏源码既有状态。
    cx.dispatch_action(Find);
    cx.dispatch_action(crate::actions::FindReplace);
    cx.dispatch_action(GoToLine);
    b2a_settle(cx, 2);
    let hidden_after = cx.update(|_, cx| {
        let e = source_ed.read(cx);
        (
            e.test_find_state().0,
            e.test_find_current_range(),
            e.test_goto_state().0,
        )
    });
    assert_eq!(
        hidden_after,
        (hidden_find0.0, hidden_find0.1, false),
        "Wy 面 Find/GoToLine 不得改动隐藏源码 find/goto 状态"
    );

    // 源码选项卡回归：.txt 上 Ctrl+F / Ctrl+G 仍打开各自卡片。
    let (tp, _) = b2a2_open(&app, cx, "find-goto-source", "txt", body);
    cx.update(|window, cx| {
        let f = app.read(cx).editor_focus_handle(cx);
        window.focus(&f, cx);
    });
    b2a_settle(cx, 1);
    cx.dispatch_action(Find);
    b2a_settle(cx, 2);
    let (txt_find_open, txt_goto_open) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let ed = m.tabs[m.active_tab].payload.editor.read(cx);
        (ed.test_find_state().0, ed.test_goto_state().0)
    });
    assert!(txt_find_open, "源码 .txt Ctrl+F 应打开 find 条");
    assert!(!txt_goto_open, "脚手架：find 打开时 goto 仍关闭");
    let txt_ed = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[m.active_tab].payload.editor.clone()
    });
    cx.update(|window, cx| {
        txt_ed.update(cx, |e, ecx| e.close_find(window, ecx));
    });
    b2a_settle(cx, 2);
    cx.dispatch_action(GoToLine);
    b2a_settle(cx, 2);
    let txt_goto_open2 = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[m.active_tab].payload.editor.read(cx).test_goto_state().0
    });
    assert!(txt_goto_open2, "源码 .txt Ctrl+G 应打开跳转行卡片");

    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&tp);
}

#[gpui::test]
async fn sidebar_search_live2_tracks_edits_and_jumps_to_visible_wy(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    b2a2_clear_folder(&app, cx);

    let mut doc = String::new();
    for i in 0..80 {
        if i == 60 {
            doc.push_str("SEARCH_HIT marker\n\n");
        } else {
            doc.push_str(&format!("filler line {i}\n\n"));
        }
    }
    let (p, idx) = b2a2_open(&app, cx, "search-live2", "md", &doc);
    assert!(
        b2a2_surface_is_wy(&app, cx, shell_core::model::WySurfaceRole::Live, true),
        "默认 md 应处于 live2"
    );
    let (live, cg0, source_text0, source_ver0, source_sel0) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.live2.clone().expect("live2");
        let ed = t.payload.editor.read(cx);
        (
            wy.clone(),
            wy.read(cx).content_gen(),
            ed.value(),
            ed.version(),
            (ed.cursor_position(), ed.selection().range()),
        )
    });

    b2a2_open_search(&app, cx);
    b2a2_set_search(&app, cx, "SEARCH_HIT");
    let scan1 = cx.update(|_, cx| {
        app.read(cx)
            .model
            .borrow()
            .search_scan
            .clone()
            .expect("应生成搜索扫描缓存")
    });
    assert_eq!(
        scan1.surface,
        SidebarSearchSurface::WyLive,
        "live2 搜索应标记 WyLive 面"
    );
    assert_eq!(
        scan1.content_gen, cg0,
        "live2 搜索缓存代号应等于 live2 content_gen"
    );
    assert!(
        scan1
            .line_hits
            .iter()
            .any(|h| h.line == 120 && h.snippet.contains("SEARCH_HIT")),
        "应在源码第 120 行命中 SEARCH_HIT：{:?}",
        scan1.line_hits
    );
    let row1_id = Box::leak(format!("sidebar-search-line-{idx}-120").into_boxed_str());
    let row1 = cx
        .debug_bounds(row1_id)
        .expect("live2 搜索命中行应渲染");
    cx.simulate_click(row1.center(), Default::default());
    b2a_settle(cx, 8);
    let live_offset = cx.update(|_, cx| {
        let a = app.read(cx);
        (-a.model.borrow().tabs[idx].live_vscroll.offset().y).as_f32()
    });
    assert!(
        live_offset > 10.0,
        "点击命中后 live2 应实际滚动（offset={live_offset:.0}px）"
    );
    let (source_text1, source_ver1, source_sel1) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let ed = m.tabs[idx].payload.editor.read(cx);
        (ed.value(), ed.version(), (ed.cursor_position(), ed.selection().range()))
    });
    assert_eq!(source_text1, source_text0, "live2 命中跳转不得改隐藏源码");
    assert_eq!(source_ver1, source_ver0, "live2 命中跳转不得改隐藏源码版本");
    assert_eq!(source_sel1, source_sel0, "live2 命中跳转不得改隐藏源码选区");

    // 编辑器内容变更后，同查询下新词应经失效重扫出现。
    b2a2_set_search(&app, cx, "AFTER_EDIT_TOKEN");
    let scan_none = cx.update(|_, cx| {
        app.read(cx).model.borrow().search_scan.clone().unwrap()
    });
    assert_eq!(scan_none.surface, SidebarSearchSurface::WyLive);
    assert_eq!(scan_none.content_gen, cg0);
    assert!(scan_none.line_hits.is_empty(), "编辑前不应命中新词");
    let cg_before_edit = cg0;
    cx.update(|window, cx| {
        live.update(cx, |w, wcx| {
            let end = w.len();
            w.set_caret(end);
            assert!(
                w.paste_text(window, "\n\nAFTER_EDIT_TOKEN\n", wcx),
                "live2 追加新词应成功"
            );
        });
    });
    b2a_settle(cx, 4);
    let (scan2, cg_after_edit) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (
            m.search_scan.clone().expect("编辑后应重扫"),
            m.tabs[idx].live2.as_ref().unwrap().read(cx).content_gen(),
        )
    });
    assert_eq!(scan2.surface, SidebarSearchSurface::WyLive);
    assert_eq!(scan2.content_gen, cg_after_edit);
    assert!(
        cg_after_edit > cg_before_edit,
        "live2 编辑应推进 content_gen"
    );
    let hit2 = scan2
        .line_hits
        .iter()
        .find(|h| h.snippet.contains("AFTER_EDIT_TOKEN"))
        .cloned()
        .expect("live2 编辑后新词应命中");
    let hit2_id = Box::leak(format!("sidebar-search-line-{idx}-{}", hit2.line).into_boxed_str());
    assert!(
        cx.debug_bounds(hit2_id).is_some(),
        "新命中行应渲染：line={}",
        hit2.line
    );

    // 退出 live → 分屏源码面：扫描切回 Source，点击命中落源码选区。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b2a_settle(cx, 10);
    assert!(
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            matches!(
                m.tabs[idx].active_text_surface(&*cx),
                shell_core::model::ActiveTextSurface::SourceEditor {
                    editable: true,
                    frozen: false,
                    ..
                }
            )
        }),
        "退出 live 后应为可编辑源码面"
    );
    let (source_ed, source_text_split) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.clone(),
            t.payload.editor.read(cx).value(),
        )
    });
    assert!(
        source_text_split.contains("AFTER_EDIT_TOKEN"),
        "退出 live 提交后源码应含 live2 编辑：{source_text_split:?}"
    );
    let (scan3, source_ver_split) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            m.search_scan.clone().expect("分屏源码面应重扫"),
            t.payload.editor.read(cx).version(),
        )
    });
    assert_eq!(
        scan3.surface,
        SidebarSearchSurface::Source,
        "分屏源码面搜索应标记 Source"
    );
    assert_eq!(
        scan3.content_gen, source_ver_split,
        "分屏源码面搜索代号应等于 editor version"
    );
    let hit3 = scan3
        .line_hits
        .iter()
        .find(|h| h.snippet.contains("AFTER_EDIT_TOKEN"))
        .cloned()
        .expect("分屏源码面应命中新词");
    let row3_id = Box::leak(format!("sidebar-search-line-{idx}-{}", hit3.line).into_boxed_str());
    let row3 = cx
        .debug_bounds(row3_id)
        .expect("分屏命中行应渲染");
    cx.simulate_click(row3.center(), Default::default());
    b2a_settle(cx, 2);
    let (caret_line, sel_range) = cx.update(|_, cx| {
        let ed = source_ed.read(cx);
        (ed.cursor_position().0, ed.selection().range())
    });
    assert_eq!(caret_line, hit3.line, "分屏源码命中应落目标行");
    assert_eq!(sel_range, hit3.range, "分屏源码命中应选中命中区间");

    // pending 只读 md_wy 面：扫描走 PendingReadonly，点击命中把目标钉到 md_wy。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.enter_live_pending_for_tab(idx, window, cx));
    });
    b2a_settle(cx, 4);
    assert!(
        b2a2_surface_is_wy(
            &app,
            cx,
            shell_core::model::WySurfaceRole::PendingReadonly,
            false
        ),
        "pending 期活动面应为只读 WyEditor(PendingReadonly)"
    );
    let (md_wy, md_wy_cg, scan4) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let wy = m.tabs[idx].payload.md_wy.clone().expect("pending md_wy");
        (
            wy.clone(),
            wy.read(cx).content_gen(),
            m.search_scan.clone().expect("pending 面应重扫"),
        )
    });
    assert_eq!(
        scan4.surface,
        SidebarSearchSurface::WyPendingReadonly,
        "pending 搜索应标记 WyPendingReadonly"
    );
    assert_eq!(
        scan4.content_gen, md_wy_cg,
        "pending 搜索代号应等于 md_wy content_gen"
    );
    let hit4 = scan4
        .line_hits
        .iter()
        .find(|h| h.snippet.contains("AFTER_EDIT_TOKEN"))
        .cloned()
        .expect("pending md_wy 应命中新词");
    let row4_id = Box::leak(format!("sidebar-search-line-{idx}-{}", hit4.line).into_boxed_str());
    let row4 = cx
        .debug_bounds(row4_id)
        .expect("pending 命中行应渲染");
    let hidden_sel_before = cx.update(|_, cx| {
        let ed = source_ed.read(cx);
        (ed.cursor_position(), ed.selection().range())
    });
    cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .payload
            .md_wy_vscroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
    });
    b2a_settle(cx, 2);
    let row4 = cx
        .debug_bounds(row4_id)
        .unwrap_or(row4);
    cx.simulate_click(row4.center(), Default::default());
    b2a_settle(cx, 8);
    let pending_offset = cx.update(|_, cx| {
        let a = app.read(cx);
        (-a.model.borrow().tabs[idx].payload.md_wy_vscroll.offset().y).as_f32()
    });
    assert!(
        pending_offset > 10.0,
        "pending md_wy 命中点击应实际滚动（offset={pending_offset:.0}px）"
    );
    let hidden_sel_after = cx.update(|_, cx| {
        let ed = source_ed.read(cx);
        (ed.cursor_position(), ed.selection().range())
    });
    assert_eq!(
        hidden_sel_after, hidden_sel_before,
        "pending md_wy 命中点击不得改隐藏源码选区"
    );

    let _ = std::fs::remove_file(&p);
}

#[gpui::test]
async fn sidebar_search_media_readonly_preview_uses_content_mirror(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    b2a2_clear_folder(&app, cx);

    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let source_ed = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.editor.clone()
    });
    let img_path = b2a_temp("media-readonly", "png");
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            let viewer = cx.new(|cx| image_viewer::ImageViewer::new(img_path.clone(), cx));
            {
                let mut m = app.model.borrow_mut();
                let t = &mut m.tabs[idx];
                t.payload.reader = MediaReader::Image(viewer);
                t.payload.readonly_preview = true;
                t.payload.content =
                    gpui::SharedString::from("header line\nMEDIA_MIRROR_TOKEN here\n");
            }
            source_ed.update(cx, |ed, _| ed.set_text("SOURCE_EDITOR_ONLY\n"));
        });
    });
    b2a_settle(cx, 3);
    b2a2_open_search(&app, cx);
    b2a2_set_search(&app, cx, "MEDIA_MIRROR");
    let (scan, ed_value, ed_selection) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let ed = m.tabs[idx].payload.editor.read(cx);
        (
            m.search_scan.clone().expect("媒体只读预览应生成扫描缓存"),
            ed.value(),
            (ed.cursor_position(), ed.selection().range()),
        )
    });
    assert_eq!(
        scan.surface,
        SidebarSearchSurface::Source,
        "媒体面扫描保持 Source 旧口径"
    );
    assert!(
        scan.line_hits
            .iter()
            .any(|h| h.line == 1 && h.snippet.contains("MEDIA_MIRROR_TOKEN")),
        "媒体 readonly_preview 应扫描 content 镜像：{:?}",
        scan.line_hits
    );
    assert!(
        !scan
            .line_hits
            .iter()
            .any(|h| h.snippet.contains("SOURCE_EDITOR_ONLY")),
        "媒体 readonly_preview 不应扫描被隐藏的 editor 内容"
    );
    let row_id = Box::leak(format!("sidebar-search-line-{idx}-1").into_boxed_str());
    let row = cx
        .debug_bounds(row_id)
        .expect("媒体镜像命中行应渲染");
    cx.simulate_click(row.center(), Default::default());
    b2a_settle(cx, 2);
    let (ed_value_after, ed_selection_after) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let ed = m.tabs[idx].payload.editor.read(cx);
        (ed.value(), (ed.cursor_position(), ed.selection().range()))
    });
    assert_eq!(ed_value_after, ed_value, "媒体命中点击应 no-op（不改源码文本）");
    assert_eq!(
        ed_selection_after, ed_selection,
        "媒体命中点击应 no-op（不改源码选区）"
    );

    let _ = std::fs::remove_file(&img_path);
}

#[gpui::test]
async fn sidebar_toc_live2_refreshes_after_edit_and_undo(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let body = "# 第一节\n\n正文\n\n# 第二节\n\n正文\n\n# 第三节\n\n正文\n";
    let (p, idx) = b2a2_open(&app, cx, "toc-live2-refresh", "md", body);
    assert!(
        b2a2_surface_is_wy(&app, cx, shell_core::model::WySurfaceRole::Live, true),
        "默认 md 应处于 live2"
    );
    b2a2_open_toc(&app, cx);
    let (live, cg0, toc_len0) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.live2.clone().expect("live2");
        let cache_len = m
            .tabs
            .get(idx)
            .and_then(|_| a.sidebar.toc_cache.as_ref())
            .map(|c| c.3.len());
        (wy.clone(), t.live2.as_ref().unwrap().read(cx).content_gen(), cache_len)
    });
    assert_eq!(toc_len0, Some(3), "初始目录应缓存 3 个标题");
    let scroll_is_live0 = cx.update(|_, cx| {
        let a = app.read(cx);
        matches!(
            a.sidebar.toc_cache.as_ref().map(|c| &c.5),
            Some(shell_core::model::MdTocScroll::Unified(e)) if e == &live
        )
    });
    assert!(scroll_is_live0, "目录跳转目标应指向可见 live2 实体");
    assert!(
        cx.debug_bounds("sidebar-toc-md-2").is_some(),
        "初始第三个目录条目应渲染"
    );

    // 追加新标题 → live2 内容代号推进、目录缓存失效并出现第四项。
    cx.update(|window, cx| {
        live.update(cx, |w, wcx| {
            let end = w.len();
            w.set_caret(end);
            assert!(
                w.paste_text(window, "\n\n# 第四节\n\n正文\n", wcx),
                "live2 追加标题应成功"
            );
        });
    });
    b2a_settle(cx, 4);
    let cg1 = cx.update(|_, cx| live.read(cx).content_gen());
    assert!(cg1 > cg0, "live2 追加标题应推进 content_gen");
    let (toc_len1, cache_cg1, cache_is_live1) = cx.update(|_, cx| {
        let a = app.read(cx);
        let c = a.sidebar.toc_cache.as_ref().expect("追加后目录缓存");
        (
            c.3.len(),
            c.2,
            matches!(&c.5, shell_core::model::MdTocScroll::Unified(e) if e == &live),
        )
    });
    assert_eq!(toc_len1, 4, "追加标题后目录应有 4 项");
    assert_eq!(cache_cg1, cg1, "目录缓存代号应同步 live2 新 content_gen");
    assert!(cache_is_live1, "目录跳转目标仍应指向 live2 实体");
    assert!(
        cx.debug_bounds("sidebar-toc-md-3").is_some(),
        "新追加的第四个目录条目应渲染"
    );

    // Undo 撤销追加 → 目录回到 3 项、第四项消失。
    b2a2_dispatch_edit(&app, cx, Box::new(Undo));
    b2a_settle(cx, 4);
    let cg2 = cx.update(|_, cx| live.read(cx).content_gen());
    assert!(cg2 > cg1, "Undo 也应推进 content_gen 以刷新目录");
    let (toc_len2, cache_cg2) = cx.update(|_, cx| {
        let a = app.read(cx);
        let c = a.sidebar.toc_cache.as_ref().expect("Undo 后目录缓存");
        (c.3.len(), c.2)
    });
    assert_eq!(toc_len2, 3, "Undo 后目录应回到 3 项");
    assert_eq!(cache_cg2, cg2, "Undo 后目录缓存代号应同步");
    assert!(
        cx.debug_bounds("sidebar-toc-md-3").is_none(),
        "Undo 后第四个目录条目应消失"
    );
    assert!(
        cx.debug_bounds("sidebar-toc-md-2").is_some(),
        "Undo 后第三个目录条目应仍在"
    );

    let _ = std::fs::remove_file(&p);
}

#[gpui::test]
async fn sidebar_toc_live2_click_and_pending_md_wy_target(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    let mut doc = String::new();
    for i in 0..40 {
        doc.push_str(&format!("# 大标题 {i}\n\n正文 {i}\n\n"));
    }
    let (p, idx) = b2a2_open(&app, cx, "toc-live2-click", "md", &doc);
    assert!(
        b2a2_surface_is_wy(&app, cx, shell_core::model::WySurfaceRole::Live, true),
        "默认 md 应处于 live2"
    );
    b2a2_open_toc(&app, cx);
    let (live, live_vscroll, target_line) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.live2.clone().expect("live2");
        let line = wy.read(cx).toc_entries()[18].0;
        (wy, t.live_vscroll.clone(), line)
    });
    let before = cx.update(|_w, _cx| (-live_vscroll.offset().y).as_f32());
    assert_eq!(before, 0.0, "初始 live2 滚动应在顶部");
    let row = cx
        .debug_bounds("sidebar-toc-md-18")
        .expect("live2 应渲染第 18 个目录条目");
    assert!(target_line > 0, "第 18 个目录条目应对应正文中的源码行");
    cx.simulate_click(row.center(), Default::default());
    b2a_settle(cx, 8);
    let after = cx.update(|_w, _cx| (-live_vscroll.offset().y).as_f32());
    assert!(
        after > 10.0,
        "点击目录应把 live2 滚动到对应标题（after={after:.0}px）"
    );

    // 退出 live 后进入 pending：可见 Wy 切换为只读 md_wy，目录点击应滚 md_wy。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b2a_settle(cx, 10);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.enter_live_pending_for_tab(idx, window, cx));
    });
    b2a_settle(cx, 4);
    assert!(
        b2a2_surface_is_wy(
            &app,
            cx,
            shell_core::model::WySurfaceRole::PendingReadonly,
            false
        ),
        "pending 期活动面应为只读 WyEditor(PendingReadonly)"
    );
    let (md_wy, md_wy_vscroll, md_target_line) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.payload.md_wy.clone().expect("pending md_wy");
        let line = wy.read(cx).toc_entries()[18].0;
        (wy, t.payload.md_wy_vscroll.clone(), line)
    });
    let cache_is_pending_wy = cx.update(|_, cx| {
        let a = app.read(cx);
        matches!(
            a.sidebar.toc_cache.as_ref().map(|c| &c.5),
            Some(shell_core::model::MdTocScroll::Unified(e)) if e == &md_wy
        )
    });
    assert!(
        cache_is_pending_wy,
        "pending 期目录跳转目标应切换到可见 md_wy 实体"
    );
    cx.update(|_w, _cx| {
        md_wy_vscroll.set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
    });
    b2a_settle(cx, 2);
    let before_pending = cx.update(|_w, _cx| (-md_wy_vscroll.offset().y).as_f32());
    let row_pending = cx
        .debug_bounds("sidebar-toc-md-18")
        .expect("pending md_wy 应渲染第 18 个目录条目");
    assert!(
        md_target_line > 0,
        "pending md_wy 第 18 个目录条目应对应正文中的源码行"
    );
    cx.simulate_click(row_pending.center(), Default::default());
    b2a_settle(cx, 8);
    let after_pending = cx.update(|_w, _cx| (-md_wy_vscroll.offset().y).as_f32());
    assert!(
        after_pending > before_pending + 10.0,
        "点击目录应把 pending md_wy 滚动到对应标题（{before_pending:.0} -> {after_pending:.0}px）"
    );

    let _ = std::fs::remove_file(&p);
}

/// 全屏预览 + md_wy 未 loaded（后台装配在途）：render 仍显示 md_wy 宿主，active_text_surface
/// 必须是非编辑只读 Wy 面——paste/菜单 undo/find/goto/f3 一律不得写隐藏源码或开其卡片。
#[gpui::test]
async fn fullscreen_unloaded_md_wy_routes_to_non_editable_wy_not_hidden_source(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    let (p, idx) = b2a2_open(
        &app,
        cx,
        "fullscreen-unloaded-wy",
        "md",
        "原始内容 foo\n第二行\n",
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b2a_settle(cx, 8);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_fullscreen(window, cx));
    });
    let unloaded = cx.update(|window, cx| {
        let wy = cx.new(|cx| markdown_wysiwyg::WyEditor::new(window, cx));
        {
            let mut m = app.read(cx).model.borrow_mut();
            let t = &mut m.tabs[idx];
            t.payload.md_wy = Some(wy.clone());
            t.payload.preview_on = true;
            t.payload.preview_fullscreen = true;
            t.payload.readonly_preview = false;
            t.payload.loading_lock = false;
        }
        wy
    });
    b2a_settle(cx, 4);
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        assert!(!unloaded.read(cx).is_loaded(), "脚手架：md_wy 应为未 loaded 空壳");
        assert!(a.md_wy_preview().is_some(), "render 分支应走 md_wy 宿主");
        assert!(
            t.visible_wy_editor(&*cx).is_none(),
            "未 loaded 时 visible_wy_editor 仍 None"
        );
        match t.active_text_surface(&*cx) {
            shell_core::model::ActiveTextSurface::WyEditor(v) => {
                assert_eq!(v.entity.entity_id(), unloaded.entity_id());
                assert_eq!(v.role, shell_core::model::WySurfaceRole::PreviewReadonly);
                assert!(!v.editable, "未 loaded 全屏预览面必须不可编辑");
            }
            _ => panic!("全屏未 loaded md_wy 活动面应为非编辑 WyEditor，不得回落隐藏源码"),
        }
    });
    let source_ed = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.editor.clone()
    });
    let (src_text0, src_ver0, src_sel0, src_find0, src_goto0) = cx.update(|_, cx| {
        let e = source_ed.read(cx);
        (
            e.value(),
            e.version(),
            (e.cursor_position(), e.selection().range()),
            (e.test_find_state().0, e.test_find_current_range()),
            e.test_goto_state().0,
        )
    });

    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "FULLSCREEN_UNLOADED_PASTE".to_string(),
    ));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    b2a_settle(cx, 2);
    for (action, tag) in [
        (Box::new(Undo) as Box<dyn gpui::Action>, "菜单 Undo"),
        (Box::new(Redo) as Box<dyn gpui::Action>, "菜单 Redo"),
        (Box::new(Cut) as Box<dyn gpui::Action>, "菜单 Cut"),
    ] {
        b2a2_dispatch_edit(&app, cx, action);
        let (text, ver) = cx.update(|_, cx| {
            let e = source_ed.read(cx);
            (e.value(), e.version())
        });
        assert_eq!(text, src_text0, "{tag} 不得写隐藏源码");
        assert_eq!(ver, src_ver0, "{tag} 不得推进隐藏源码版本");
    }
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.find_in_active_tab(window, cx);
            app.goto_line_in_active_tab(window, cx);
            app.find_step_in_active_tab(window, cx, true);
            app.find_step_in_active_tab(window, cx, false);
        });
    });
    b2a_settle(cx, 2);
    let (src_text1, src_ver1, src_sel1, src_find1, src_goto1, wy_text, wy_loaded) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            let e = t.payload.editor.read(cx);
            (
                e.value(),
                e.version(),
                (e.cursor_position(), e.selection().range()),
                (e.test_find_state().0, e.test_find_current_range()),
                e.test_goto_state().0,
                unloaded.read(cx).text().to_string(),
                unloaded.read(cx).is_loaded(),
            )
        });
    assert_eq!(src_text1, src_text0, "paste/菜单/find/goto 不得写隐藏源码");
    assert_eq!(src_ver1, src_ver0, "paste/菜单/find/goto 不得推进隐藏源码版本");
    assert_eq!(src_sel1, src_sel0, "不得改动隐藏源码选区");
    assert_eq!(src_find1, src_find0, "find/F3 不得对隐藏源码开卡或步进");
    assert!(!src_goto1 && !src_goto0, "goto 不得对隐藏源码开卡");
    assert!(wy_text.is_empty() && !wy_loaded, "未 loaded md_wy 空壳不得被写入/标记 loaded");

    let _ = std::fs::remove_file(&p);
}

/// 搜索缓存键：None（pending 占位）→ Source 迁移且源码 editor 版本不变时，同 query
/// 不得命中占位期缓存的空结果，必须失效重扫出源码命中。
#[gpui::test]
async fn sidebar_search_none_to_source_migration_rescans_same_query(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    b2a2_clear_folder(&app, cx);
    let (p, idx) = b2a2_open(
        &app,
        cx,
        "search-none-source",
        "txt",
        "SOURCE_MIGRATE_TOKEN\nline2\n",
    );
    let src_ver0 = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[idx].payload.editor.read(cx).version()
    });
    // 强制 pending 占位态：live_edit=true + pending + live2 未 loaded + md_wy None →
    // ActiveTextSurface::None。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let shell = cx.new(|cx| markdown_wysiwyg::WyEditor::new(window, cx));
            let mut m = app.model.borrow_mut();
            let t = &mut m.tabs[idx];
            t.payload.md_wy = None;
            t.live_edit = true;
            t.live2 = Some(shell);
            t.begin_live_open_pending();
            t.payload.loading_lock = false;
            t.payload.preview_on = false;
        });
    });
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        assert!(
            matches!(
                m.tabs[idx].active_text_surface(&*cx),
                shell_core::model::ActiveTextSurface::None
            ),
            "脚手架：应为 pending 占位 None 面"
        );
    });
    b2a2_open_search(&app, cx);
    b2a2_set_search(&app, cx, "SOURCE_MIGRATE_TOKEN");
    let scan1 = cx.update(|_, cx| {
        app.read(cx)
            .model
            .borrow()
            .search_scan
            .clone()
            .expect("占位面应生成扫描缓存")
    });
    assert_eq!(
        scan1.surface,
        SidebarSearchSurface::Placeholder,
        "None 占位面应使用独立 Placeholder 缓存身份"
    );
    assert!(
        scan1.line_hits.is_empty(),
        "占位面无可见正文，不得扫描隐藏源码：{:?}",
        scan1.line_hits
    );

    // 退出 pending 回源码面（同 tab / 同 query / editor 版本不变）→ 必须失效重扫。
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.abort_pending_live_to_source(idx, cx));
    });
    b2a_settle(cx, 6);
    let (scan2, src_ver1) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (
            m.search_scan.clone().expect("迁移回源码面后应重扫"),
            m.tabs[idx].payload.editor.read(cx).version(),
        )
    });
    assert_eq!(src_ver1, src_ver0, "脚手架：迁移不应改源码版本（必须靠面身份失效）");
    assert_eq!(
        scan2.surface,
        SidebarSearchSurface::Source,
        "迁移回源码面后缓存面应切为 Source"
    );
    assert!(
        scan2
            .line_hits
            .iter()
            .any(|h| h.line == 0 && h.snippet.contains("SOURCE_MIGRATE_TOKEN")),
        "None→Source 迁移后同 query 必须重扫出源码命中（不得复用占位空缓存）：{:?}",
        scan2.line_hits
    );

    let _ = std::fs::remove_file(&p);
}
