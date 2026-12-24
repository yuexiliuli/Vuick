// batch4S 回归：WYSIWYG ↔ 源码模式切换迁移锚点、预览 OFF→ON 滚动恢复与同步基线、
// 编辑器驱动预览目标超时释放（预览→源码反向同步恢复）。

fn b4s_temp(tag: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "gpui-b4s-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

fn b4s_settle(cx: &mut VisualTestContext, n: usize) {
    for _ in 0..n {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
}

/// 4 行一节的 Markdown 夹具：`## 章节 i\n\n段落 i 内容。\n\n`，第 4k 行为标题块起点。
fn b4s_md_sections(n: usize) -> String {
    (0..n)
        .map(|i| format!("## 章节 {i}\n\n段落 {i} 内容。\n\n"))
        .collect()
}

fn b4s_open_split(
    app: &Entity<EditorApp>,
    cx: &mut VisualTestContext,
    tag: &str,
    sections: usize,
) -> (std::path::PathBuf, usize) {
    let p = b4s_temp(tag, "md");
    std::fs::write(&p, b4s_md_sections(sections)).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b4s_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    // 打开即默认进入 WYSIWYG：退出到「源码编辑区 + 右栏预览」分屏态。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b4s_settle(cx, 10);
    (p, idx)
}

/// 1a：源码滚到 ~500 行切 live2 → live2 捕获滚动目标与光标（不跳顶）；live2 滚到另一行
/// 并移动光标切回源码 → 源码视口/光标恢复而非收拢到 0，且不产生脏/撤销。
#[gpui::test]
async fn b4s_live_enter_carries_source_anchor_and_exit_restores(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    b4s_settle(cx, 3);
    let (p, idx) = b4s_open_split(&app, cx, "live-anchor", 900);
    let editor = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.editor.clone()
    });

    // 源码滚到 ~500 行并置光标。
    let target_line = 500usize;
    let target_caret = cx.update(|_, cx| editor.read(cx).offset_for_line_col(target_line, 0));
    cx.update(|_, cx| {
        editor.update(cx, |ed, _| {
            ed.scroll_to_line(target_line);
            ed.set_caret_to(target_caret);
        });
    });
    b4s_settle(cx, 4);
    let source_top_before = cx.update(|_, cx| editor.read(cx).viewport_top_line());
    assert!(
        source_top_before.abs_diff(target_line) <= 2,
        "夹具前提：源码应已滚到 ~500 行（实际 {source_top_before}）"
    );

    // 切 live2（同步路径）：进入即捕获源码视口/光标，`scroll_target` 与 caret 立即迁移。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    let live = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .clone()
            .expect("切 live2 应建实体")
    });
    let (immediate_target, immediate_caret, loaded_now) = cx.update(|_, cx| {
        let l = live.read(cx);
        (l.scroll_target_line(), l.caret(), l.is_loaded())
    });
    assert!(loaded_now, "小文档同步路径 live2 应立即 loaded");
    assert_eq!(
        immediate_target,
        Some(source_top_before),
        "进入 live2 应立即把源码当前顶行设为滚动目标（不跳顶）"
    );
    assert!(
        immediate_target.is_some_and(|t| t.abs_diff(target_line) <= 4),
        "进入 live2 的滚动目标应接近 ~500 行（实际 {immediate_target:?}）"
    );
    assert_eq!(
        immediate_caret, target_caret,
        "进入 live2 应把源码光标映射到 live2 caret"
    );

    let mut live_top = None;
    for _ in 0..40 {
        b4s_settle(cx, 1);
        live_top = cx.update(|_, cx| live.read(cx).top_source_line());
        if live_top.is_some_and(|t| t.abs_diff(target_line) <= 4) {
            break;
        }
    }
    let live_top = live_top.expect("live2 渲染后应有顶行");
    assert!(
        live_top.abs_diff(target_line) <= 4,
        "live2 滚动落点应接近源码 ~500 行（实际 {live_top}）"
    );

    // live2 滚到另一行并移动光标，再切回源码。
    let target_line2 = 1200usize;
    let target_caret2 = cx.update(|_, cx| editor.read(cx).offset_for_line_col(target_line2, 0));
    cx.update(|_, cx| {
        live.update(cx, |l, _| {
            l.set_scroll_target(target_line2);
            l.set_caret(target_caret2);
        });
    });
    let mut live_top2 = None;
    for _ in 0..30 {
        b4s_settle(cx, 1);
        live_top2 = cx.update(|_, cx| live.read(cx).top_source_line());
        if live_top2.is_some_and(|t| t.abs_diff(target_line2) <= 8) {
            break;
        }
    }
    let live_top2 = live_top2.expect("live2 滚动后应有顶行");
    assert!(
        live_top2.abs_diff(target_line2) <= 8,
        "live2 应滚到 ~1200 行（实际 {live_top2}）"
    );

    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b4s_settle(cx, 10);
    let (src_top, src_head, dirty, can_undo, live_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let ed = t.payload.editor.read(cx);
        (
            ed.viewport_top_line(),
            ed.selection().head(),
            t.payload.dirty,
            ed.can_undo(),
            t.live_edit || t.live2.is_some(),
        )
    });
    assert!(!live_off, "切回应退出 live2");
    assert!(
        src_top.abs_diff(live_top2) <= 8,
        "退出 live2 应把源码视口恢复到 live2 顶行附近（source={src_top}, live={live_top2}）"
    );
    assert_ne!(src_top, 0, "退出 live2 不得把源码视口拉回 0");
    assert_eq!(
        src_head, target_caret2,
        "退出 live2 应恢复 live2 当前光标到源码选区"
    );
    assert!(!dirty, "仅滚动/移动光标不应标脏");
    assert!(!can_undo, "恢复视口/光标不得产生撤销");
    let _ = std::fs::remove_file(&p);
}

/// 1b：live2 编辑后改走编辑日志重放写回（Ops 路径）：写回收拢选区到 0 后仍恢复 live2
/// 退出时的源码视口/光标，内容写回正确且不产生撤销。
#[gpui::test]
async fn b4s_live_exit_after_edit_restores_source_view_and_caret(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    b4s_settle(cx, 3);
    let (p, idx) = b4s_open_split(&app, cx, "live-ops", 900);
    let editor = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.editor.clone()
    });
    let orig_line800 = cx.update(|_, cx| editor.read(cx).offset_for_line_col(800, 0));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b4s_settle(cx, 6);
    let live = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live2
            .clone()
            .expect("live2 应存在")
    });
    let prefix = "新增前缀\n";
    cx.update(|_, cx| {
        live.update(cx, |l, cx| {
            l.replace_range(0..0, prefix, cx);
            l.set_caret(orig_line800 + prefix.len());
            l.set_scroll_target(801);
        });
    });
    let mut live_top = None;
    for _ in 0..30 {
        b4s_settle(cx, 1);
        live_top = cx.update(|_, cx| live.read(cx).top_source_line());
        if live_top.is_some_and(|t| t.abs_diff(801) <= 8) {
            break;
        }
    }
    let live_top = live_top.expect("live2 编辑后滚动应有顶行");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b4s_settle(cx, 10);
    let (src_text, src_top, src_head, can_undo) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let ed = t.payload.editor.read(cx);
        (
            ed.value().to_string(),
            ed.viewport_top_line(),
            ed.selection().head(),
            ed.can_undo(),
        )
    });
    assert!(
        src_text.starts_with(prefix),
        "Ops 写回应把 live2 编辑写回源码（前缀缺失）"
    );
    assert!(
        src_top.abs_diff(live_top) <= 8 && src_top > 0,
        "Ops 写回后应恢复 live2 顶行（source={src_top}, live={live_top}）"
    );
    assert_eq!(
        src_head,
        orig_line800 + prefix.len(),
        "Ops 写回后应恢复 live2 光标位置而非 0"
    );
    assert!(!can_undo, "写回+恢复视口不得产生撤销");
    let _ = std::fs::remove_file(&p);
}

/// 2：分屏滚到第 N 行 → 关预览（保存锚、同步基线重置）→ 再开预览（新实体恢复锚）→
/// 预览顶保持 ~N、源码视口不被拉 0，且双向同步恢复（预览滚动能驱动源码）。
#[gpui::test]
async fn b4s_preview_off_on_restores_scroll_and_resets_sync_baseline(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    b4s_settle(cx, 3);
    let (p, idx) = b4s_open_split(&app, cx, "preview-offon", 160);
    let (editor, old_wy) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.clone(),
            t.payload.md_wy.clone().expect("分屏应有 md_wy 预览"),
        )
    });
    let old_id = old_wy.entity_id();

    // 分屏滚到第 180 行（标题行 = 块起点），等预览同步到该块。
    let target_line = 180usize;
    cx.update(|_, cx| {
        editor.update(cx, |ed, _| ed.scroll_to_line(target_line));
    });
    let mut synced_top = None;
    for _ in 0..30 {
        b4s_settle(cx, 1);
        synced_top = cx.update(|_, cx| old_wy.read(cx).top_source_line());
        if synced_top.is_some_and(|t| t.abs_diff(target_line) <= 4) {
            break;
        }
    }
    let saved_top = synced_top.expect("预览应同步到滚动目标附近");
    assert!(
        saved_top.abs_diff(target_line) <= 4,
        "夹具前提：预览顶应 = ~180 行（实际 {saved_top}）"
    );
    let source_top_before = cx.update(|_, cx| editor.read(cx).viewport_top_line());

    // 关闭预览：保存预览顶锚、清 md_wy 与同步基线。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    b4s_settle(cx, 4);
    let (preview_on_off, md_wy_none, saved_anchor, sync_preview) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.preview_on,
            t.payload.md_wy.is_none(),
            t.payload.md_wy_install.scroll_restore,
            (a.md_scroll_sync.preview_entity, a.md_scroll_sync.preview_block),
        )
    });
    assert!(!preview_on_off && md_wy_none, "关闭预览应清 md_wy");
    assert_eq!(
        saved_anchor,
        Some(saved_top),
        "关闭预览应保存预览顶源码行锚"
    );
    assert_eq!(
        sync_preview,
        (None, None),
        "预览关闭期同步基线应重置 preview_entity/preview_block（不残留旧实体基线）"
    );

    // 再开预览：重建新实体 + 恢复滚动锚。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let (new_wy, target_now) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.md_wy.clone().expect("再开应重建 md_wy"),
            t.payload.md_wy_install.scroll_restore,
        )
    });
    assert!(
        new_wy.entity_id() != old_id,
        "重开预览应换新实体（旧基线不得沿用）"
    );
    assert_eq!(target_now, None, "恢复锚应被 ON 路径消费");
    assert_eq!(
        cx.update(|_, cx| new_wy.read(cx).scroll_target_line()),
        Some(saved_top),
        "重开预览应立即把保存的滚动锚设为 scroll_target"
    );
    let mut new_top = None;
    let mut src_top = 0;
    for _ in 0..40 {
        b4s_settle(cx, 1);
        let (nt, st) = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.md_wy.as_ref().and_then(|w| w.read(cx).top_source_line()),
                t.payload.editor.read(cx).viewport_top_line(),
            )
        });
        new_top = nt;
        src_top = st;
        if new_top.is_some_and(|t| t.abs_diff(saved_top) <= 4) {
            break;
        }
    }
    let sync_entity = cx.update(|_, cx| app.read(cx).md_scroll_sync.preview_entity);
    assert!(
        new_top.is_some_and(|t| t.abs_diff(saved_top) <= 4),
        "重开预览顶应保持 ~{saved_top}（实际 {new_top:?}）"
    );
    assert_ne!(
        src_top, 0,
        "重开预览不得把源码视口拉回 0（source_top={src_top}, before={source_top_before}）"
    );
    assert_eq!(
        sync_entity,
        Some(new_wy.entity_id()),
        "同步基线应记录当前可见预览实体内身份"
    );

    // 双向同步恢复：在预览中向下滚动应驱动源码跟随前进。
    let vhand = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.md_wy_vscroll.clone()
    });
    let cur_off = cx.update(|_, _cx| (-vhand.offset().y).as_f32());
    let deeper = cur_off + 4000.0;
    cx.update(|_, _cx| {
        vhand.set_offset(gpui::point(gpui::px(0.), gpui::px(-deeper)));
    });
    let mut editor_followed = false;
    for _ in 0..40 {
        b4s_settle(cx, 1);
        let src_top_now = cx.update(|_, cx| editor.read(cx).viewport_top_line());
        if src_top_now > source_top_before + 8 {
            editor_followed = true;
            break;
        }
    }
    assert!(
        editor_followed,
        "重开预览后预览滚动应重新驱动源码前进（source 停在 {source_top_before}）"
    );
    let _ = std::fs::remove_file(&p);
}

/// 3：源码滚到末尾块（底部钳制导致预览目标块顶不可达）后 `driven_preview_target`
/// 超时释放（最终 None）；随后在预览中向上滚动能反向驱动源码（源码视口变化）。
#[gpui::test]
async fn b4s_driven_preview_target_times_out_and_preview_drives_editor(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    b4s_settle(cx, 3);
    // 夹具：文首为可见段落，其后 400 行 link reference definition（CommonMark 预览不渲染，
    // 编辑区仍逐行占高）。滚到文末时编辑区底部顶行远晚于预览底部钳制顶块（顶块=可见
    // 段落行），能判别「超时释放后静态回拉把源码拉回预览顶块」缺陷。
    let p = b4s_temp("driven-timeout", "md");
    let mut body = String::from("# 可见标题\n\n可见段落尾部。\n\n");
    for i in 0..400 {
        body.push_str(&format!("[ref-{i}]: https://example.com/{i} \"title\"\n"));
    }
    std::fs::write(&p, body).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    b4s_settle(cx, 8);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    b4s_settle(cx, 10);
    let (editor, mdw, vhand) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.clone(),
            t.payload.md_wy.clone().expect("预览应存在"),
            t.payload.md_wy_vscroll.clone(),
        )
    });
    let last_line = cx.update(|_, cx| editor.read(cx).line_count().saturating_sub(1));
    cx.update(|_, cx| {
        editor.update(cx, |ed, _| ed.scroll_to_line(last_line));
    });
    // 滚到末尾块驱动预览：若干帧内应出现 driven_preview_target（目标块顶因底部钳制
    // 与预览顶块不等）。
    let mut drove = None;
    for _ in 0..5 {
        b4s_settle(cx, 1);
        drove = cx.update(|_, cx| app.read(cx).md_scroll_sync.driven_preview_target);
        if drove.is_some() {
            break;
        }
    }
    assert!(
        drove.is_some(),
        "源码滚到末尾块应驱动预览并挂起 driven_preview_target"
    );
    // 宽限期（DRIVEN_PREVIEW_MAX_AWAIT=8）后目标必须释放，不得永久悬挂。
    let mut released = false;
    let mut released_state = None;
    for _ in 0..20 {
        b4s_settle(cx, 1);
        let state = cx.update(|_, cx| {
            let a = app.read(cx);
            (
                a.md_scroll_sync.driven_preview_target,
                mdw.read(cx).top_source_line(),
                editor.read(cx).viewport_top_line(),
            )
        });
        if state.0.is_none() {
            released = true;
            released_state = Some(state);
            break;
        }
    }
    assert!(
        released,
        "driven_preview_target 应在宽限超时/到达后释放为 None（不得永久悬挂）"
    );
    let (_, preview_top_at_release, editor_top_at_release) =
        released_state.expect("释放态应被记录");
    assert!(
        editor_top_at_release >= last_line.saturating_sub(60),
        "超时释放当帧不得把源码从底部静态拉回预览顶块（last={last_line}, release={editor_top_at_release}, preview={preview_top_at_release:?}）"
    );
    // 释放后保持静止若干帧仍不得静态回拉：源码应留在底部，且明显晚于预览底部钳制顶块。
    for _ in 0..4 {
        b4s_settle(cx, 1);
    }
    let (editor_top_hold, preview_top_hold) = cx.update(|_, cx| {
        (
            editor.read(cx).viewport_top_line(),
            mdw.read(cx).top_source_line(),
        )
    });
    assert!(
        editor_top_hold >= last_line.saturating_sub(60),
        "超时释放后静止帧不得静态拉回源码（last={last_line}, held={editor_top_hold}, preview={preview_top_hold:?}）"
    );
    assert!(
        preview_top_hold.is_some_and(|pt| pt + 10 <= editor_top_hold),
        "夹具前提：预览底部钳制顶块应明显早于源码底部顶行，才能判别静态回拉（preview={preview_top_hold:?}, editor={editor_top_hold}）"
    );

    // 记录释放后源码顶行，然后在预览中向上滚动 → 应反向驱动源码。
    let (editor_top_before, preview_top_before) = cx.update(|_, cx| {
        (
            editor.read(cx).viewport_top_line(),
            mdw.read(cx).top_source_line(),
        )
    });
    let cur_off = cx.update(|_, _cx| (-vhand.offset().y).as_f32());
    let up = (cur_off - 3000.0).max(0.0);
    cx.update(|_, _cx| {
        vhand.set_offset(gpui::point(gpui::px(0.), gpui::px(-up)));
    });
    let mut editor_moved = None;
    for _ in 0..40 {
        b4s_settle(cx, 1);
        let (et, pt, dt) = cx.update(|_, cx| {
            let a = app.read(cx);
            (
                editor.read(cx).viewport_top_line(),
                mdw.read(cx).top_source_line(),
                a.md_scroll_sync.driven_preview_target,
            )
        });
        if et != editor_top_before {
            editor_moved = Some((et, pt, dt));
            break;
        }
    }
    let (after_top, _pt, dt_after) =
        editor_moved.expect("预览向上滚动应能反向驱动源码（driven 释放后反向同步恢复）");
    assert!(
        after_top < editor_top_before,
        "预览向上滚动应把源码顶行向上带（before={editor_top_before}, after={after_top}, preview_before={preview_top_before:?}）"
    );
    assert_eq!(dt_after, None, "反向同步期间 driven_preview_target 应保持 None");
    let _ = std::fs::remove_file(&p);
}
