// batch2A-1 回归：可见面只读/解锁、阅读进度目标清理、全屏预览读数、live2 搜索缓存失效。

fn b2a_settle(cx: &mut VisualTestContext, n: usize) {
    for _ in 0..n {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
}

fn b2a_temp(tag: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "gpui-b2a-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

#[gpui::test]
async fn live_enter_keeps_source_readonly_and_exit_unlocks_writeback(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    let p = b2a_temp("live-ro", "md");
    std::fs::write(&p, "# 标题\n\n正文行。\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);

    // 默认 Markdown 打开即 live：隐藏源码只读，活动面为 live2（Live, editable）。
    let (live_edit, source_ro, live_loaded) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_edit,
            t.payload.editor.read(cx).is_readonly(),
            t.live2.as_ref().is_some_and(|l| l.read(cx).is_loaded()),
        )
    });
    assert!(live_edit, "默认 Markdown 应进入 live");
    assert!(source_ro, "live 态隐藏源码应只读");
    assert!(live_loaded, "小文档 live2 应已装配完成");
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        match m.tabs[idx].active_text_surface(&*cx) {
            shell_core::model::ActiveTextSurface::WyEditor(v) => {
                assert_eq!(v.role, shell_core::model::WySurfaceRole::Live);
                assert!(v.editable);
            }
            _ => panic!("live 态活动面应为 WyEditor(Live)"),
        }
    });

    // 直接经 live2 公开 paste_text 编辑：只落到 live2，隐藏源码不镜像。
    let live = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .clone()
            .expect("live2 实体")
    });
    cx.update(|window, cx| {
        live.update(cx, |w, wcx| {
            assert!(w.paste_text(window, "LIVE_INS", wcx), "live2 paste_text 应消费");
        });
    });
    let (live_text, source_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live2.as_ref().unwrap().read(cx).text().to_string(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert!(live_text.contains("LIVE_INS"), "live2 应收到编辑");
    assert!(
        !source_text.contains("LIVE_INS"),
        "live 期间隐藏源码不应同步镜像（提交时写回）"
    );

    // 退出 live（toggle OFF / commit）→ 源码解锁且写回不丢。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b2a_settle(cx, 10);
    let (live_edit_off, live2_off, source_ro_off, source_text_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_edit,
            t.live2.is_some(),
            t.payload.editor.read(cx).is_readonly(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert!(!live_edit_off && !live2_off, "toggle OFF 应退出 live");
    assert!(!source_ro_off, "退出 live 后源码应解锁可编辑");
    assert!(
        source_text_off.contains("LIVE_INS"),
        "退出 live 写回不得丢编辑（{source_text_off:?}）"
    );
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        match m.tabs[idx].active_text_surface(&*cx) {
            shell_core::model::ActiveTextSurface::SourceEditor {
                editable, frozen, ..
            } => {
                assert!(editable && !frozen, "源码态活动面应为可编辑 SourceEditor");
            }
            _ => panic!("源码态活动面应为 SourceEditor"),
        }
    });

    // 手动再次进入 live → 源码重新只读；再次退出并写回。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b2a_settle(cx, 8);
    let (live_edit_on, source_ro_on, live_on) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_edit,
            t.payload.editor.read(cx).is_readonly(),
            t.live2.as_ref().is_some_and(|l| l.read(cx).is_loaded()),
        )
    });
    assert!(live_edit_on && live_on, "手动 toggle ON 应重新进入 live");
    assert!(source_ro_on, "手动进入 live 后隐藏源码应只读");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b2a_settle(cx, 8);
    let source_ro_final = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .payload
            .editor
            .read(cx)
            .is_readonly()
    });
    assert!(!source_ro_final, "再次 toggle OFF 后源码应解锁");
    let _ = std::fs::remove_file(&p);
}

#[gpui::test]
async fn pending_abort_and_commit_clear_restore_fields_and_unlock_source(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    let p = b2a_temp("pending-clean", "md");
    std::fs::write(&p, "# 标题\n\n正文行。\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    // 先从默认 live 退回源码态（保留 preview_on/md_wy 供 pending 只读面）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b2a_settle(cx, 6);

    // 进入 pending live 空壳 + 预置两恢复字段（同一次更新内避免非 live 帧清位）：
    // enter 清 md_restore_pending，live2_restore 保留给后续装配消费。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            {
                let mut m = app.model.borrow_mut();
                m.tabs[idx].payload.live2_restore = Some(3);
                m.tabs[idx].payload.md_restore_pending = Some((3, 0));
            }
            app.enter_live_pending_for_tab(idx, window, cx);
        });
    });
    let (pending_on, live_edit_on, source_ro_on, md_pending, live_restore, md_wy_some) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.live_open_pending.is_some(),
                t.live_edit,
                t.payload.editor.read(cx).is_readonly(),
                t.payload.md_restore_pending,
                t.payload.live2_restore,
                t.payload.md_wy.is_some(),
            )
        });
    assert!(pending_on && live_edit_on, "enter pending 应建 pending 空壳");
    assert!(source_ro_on, "pending 期隐藏源码应只读");
    assert_eq!(md_pending, None, "进入 live/pending 应清 md_restore_pending");
    assert_eq!(live_restore, Some(3), "live2_restore 应保留给 live2 装配消费");
    assert!(md_wy_some, "md_wy 应仍在以承载 pending 只读面");
    // pending md_wy 只读面：焦点应落 md_wy 而非空壳/隐藏源码。
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.payload.md_wy.clone().expect("pending 只读 md_wy");
        let want = gpui::Focusable::focus_handle(wy.read(cx), cx);
        let got = a.editor_focus_handle(cx);
        assert_eq!(got, want, "pending 期聚焦应落只读 md_wy");
    });

    // abort 路径：preview OFF 触发 abort_pending_live（清 pending/空壳、源码解锁、字段干净）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    b2a_settle(cx, 6);
    let (pending_a, live_edit_a, live2_a, source_ro_a, md_pending_a, live_restore_a) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.live_open_pending.is_some(),
                t.live_edit,
                t.live2.is_some(),
                t.payload.editor.read(cx).is_readonly(),
                t.payload.md_restore_pending,
                t.payload.live2_restore,
            )
        });
    assert!(!pending_a && !live_edit_a && !live2_a, "abort 后应退回源码态");
    assert!(!source_ro_a, "abort pending 后源码应解锁可编辑");
    assert_eq!((md_pending_a, live_restore_a), (None, None), "abort 后两恢复字段应干净");

    // commit 路径（pending 期间 toggle OFF → commit_live）：同样两字段干净 + 源码解锁。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.enter_live_pending_for_tab(idx, window, cx);
            {
                let mut m = app.model.borrow_mut();
                m.tabs[idx].payload.live2_restore = Some(7);
                m.tabs[idx].payload.md_restore_pending = Some((7, 0));
            }
            app.preview_toggle_live_test(window, cx);
        });
    });
    b2a_settle(cx, 6);
    let (pending_c, live_edit_c, live2_c, source_ro_c, md_pending_c, live_restore_c) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.live_open_pending.is_some(),
                t.live_edit,
                t.live2.is_some(),
                t.payload.editor.read(cx).is_readonly(),
                t.payload.md_restore_pending,
                t.payload.live2_restore,
            )
        });
    assert!(!pending_c && !live_edit_c && !live2_c, "pending commit 后应退回源码态");
    assert!(!source_ro_c, "pending commit 后源码应解锁可编辑");
    assert_eq!((md_pending_c, live_restore_c), (None, None), "commit 后两恢复字段应干净");
    let _ = std::fs::remove_file(&p);
}

#[gpui::test]
async fn reading_progress_targets_and_fullscreen_preview_reads_md_wy(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);

    // 默认 Markdown（带存档进度）：稳定后 md_restore_pending 必须为 None（live 负责恢复）。
    let md_path = b2a_temp("rp-default-md", "md");
    let md_body = (0..40)
        .map(|i| format!("### 第 {i} 节\n"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&md_path, md_body).unwrap();
    let md_key = session_store::reading_progress::normalize_key(&md_path);
    cx.update(|_, _cx| {
        let a = app.read(_cx);
        a.model.borrow_mut().reading_progress.insert(
            md_key.clone(),
            ReadingProgress::Markdown { top_line: 4 },
        );
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(md_path.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 10);
    let md_idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let (md_pending, md_live) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[md_idx];
        (t.payload.md_restore_pending, t.live_edit)
    });
    assert!(md_live, "默认 Markdown 应处于 live 态");
    assert_eq!(
        md_pending, None,
        "默认 Markdown 稳定后 md_restore_pending 应为 None（不因默认 live 设置）"
    );

    // txt（带存档进度）：不设 live2_restore。
    let txt_path = b2a_temp("rp-txt", "txt");
    let txt_body = (0..40)
        .map(|i| format!("text line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&txt_path, txt_body).unwrap();
    let txt_key = session_store::reading_progress::normalize_key(&txt_path);
    cx.update(|_, _cx| {
        let a = app.read(_cx);
        a.model.borrow_mut().reading_progress.insert(
            txt_key.clone(),
            ReadingProgress::Markdown { top_line: 3 },
        );
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(txt_path.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let txt_idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let (txt_live, txt_restore) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[txt_idx];
        (t.live_edit, t.payload.live2_restore)
    });
    assert!(!txt_live, "txt 不应进入 live");
    assert_eq!(txt_restore, None, "txt 有进度后 live2_restore 必须为 None");

    // 全屏预览阅读进度取 md_wy.top_source_line()（不读隐藏源码编辑区）。
    let blocks_path = b2a_temp("rp-fullscreen", "md");
    let blocks_body = (0..80)
        .map(|i| format!("### 第 {i} 节 — 全屏进度"))
        .collect::<Vec<_>>()
        .join("\n\n");
    std::fs::write(&blocks_path, blocks_body).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(blocks_path.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let fs_idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    // 退出 live → 进入预览分屏，再切全屏预览。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b2a_settle(cx, 6);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_fullscreen(window, cx));
    });
    b2a_settle(cx, 4);
    let wy = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[fs_idx]
            .payload
            .md_wy
            .clone()
            .expect("全屏预览 md_wy")
    });
    cx.update(|_, cx| wy.update(cx, |w, _| w.set_scroll_target(50)));
    let mut top = None;
    for _ in 0..60 {
        b2a_settle(cx, 2);
        top = cx.update(|_, cx| wy.read(cx).top_source_line());
        if top == Some(50) {
            break;
        }
    }
    assert_eq!(top, Some(50), "全屏预览 md_wy 应滚到目标块起点 50");
    let (src_top, pos) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[fs_idx];
        (
            t.payload.editor.read(cx).viewport_top_line(),
            m.tab_reading_position(fs_idx, &*cx),
        )
    });
    assert_ne!(src_top, 50, "脚手架：隐藏源码顶行应不同于 md_wy 阅读位");
    assert_eq!(
        pos,
        Some(ReadingProgress::Markdown { top_line: 50 }),
        "全屏预览阅读进度应取 md_wy 顶源码行"
    );
    let _ = std::fs::remove_file(&md_path);
    let _ = std::fs::remove_file(&txt_path);
    let _ = std::fs::remove_file(&blocks_path);
}

#[gpui::test]
async fn live2_edit_invalidates_search_scan_cache(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b2a_settle(cx, 3);
    let p = b2a_temp("search-scan", "md");
    std::fs::write(&p, "# 标题\n\n搜索缓存测试正文。\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b2a_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        m.search_scan = Some(std::rc::Rc::new(
            shell_scan::SidebarSearchScan::default(),
        ));
    });
    let has_before = cx.update(|_, cx| app.read(cx).model.borrow().search_scan.is_some());
    assert!(has_before, "脚手架：应先装入非空扫描缓存");
    let live = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .clone()
            .expect("默认 live2")
    });
    cx.update(|window, cx| {
        live.update(cx, |w, wcx| {
            assert!(w.paste_text(window, "NEW_TOKEN", wcx));
        });
    });
    let has_after = cx.update(|_, cx| app.read(cx).model.borrow().search_scan.is_some());
    assert!(
        !has_after,
        "live2 编辑（WyEvent::Changed）后 search_scan 缓存必须失效"
    );
    let _ = std::fs::remove_file(&p);
}
