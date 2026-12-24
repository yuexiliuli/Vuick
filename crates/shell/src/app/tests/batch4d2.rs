// batch4D2 回归：md_wy 整篇重喂单飞/合并与旧 early 守卫、大 txt 加载中预览、手动
// toggle ON 大文档异步 live2 空壳只读/焦点生命周期。

fn b4d2_temp(tag: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "gpui-b4d2-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

fn b4d2_large_doc(tag: &str, bytes: usize) -> String {
    let unit = format!("# {tag}\n正文段落用于 batch4D2 回归 {tag}。\n\n");
    let mut s = String::with_capacity(bytes + unit.len());
    while s.len() < bytes {
        s.push_str(&unit);
    }
    s
}

fn b4d2_settle(cx: &mut VisualTestContext, n: usize) {
    for _ in 0..n {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
}

/// 1a：大 rope 整篇解析在途期间多次重喂只 spawn 一次在飞任务 + 一次合并 follow-up，
/// 最终 md_wy == 编辑区最新内容。
#[gpui::test]
async fn b4d2_full_rope_single_flight_coalesces_latest_followup(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let a = b4d2_large_doc("A", 560 * 1024);
    let b = b4d2_large_doc("B", 560 * 1024);
    let c = b4d2_large_doc("C", 560 * 1024);
    assert!(
        a.len() >= 512 * 1024 && b.len() >= 512 * 1024 && c.len() >= 512 * 1024,
        "三份快照应均 ≥512KB"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let idx = app.model.borrow().active_tab;
            app.ensure_md_wy(idx, window, cx, false);
            app.model.borrow_mut().tabs[idx].payload.preview_on = true;
            // 编辑区最终内容 = C（与末尾断言 wy.text()==editor.value() 对账）。
            app.model.borrow().tabs[idx]
                .payload
                .editor
                .update(cx, |ed, cx| {
                    ed.set_rope_with_stats(Rope::from(c.as_str()), 0, Default::default());
                    cx.notify();
                });
        });
    });
    let before = shell_preview::mdwy::MD_WY_FULL_ROPE_ASYNC_SPAWNS.load(Ordering::Relaxed);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let idx = app.model.borrow().active_tab;
            // 同一同步窗口内先发起 A（在途），随后模拟两次编辑重喂 B / C。
            app.md_wy_feed_full_rope(idx, Rope::from(a.as_str()), cx);
            app.md_wy_feed_full_rope(idx, Rope::from(b.as_str()), cx);
            app.md_wy_feed_full_rope(idx, Rope::from(c.as_str()), cx);
        });
    });
    let after_calls =
        shell_preview::mdwy::MD_WY_FULL_ROPE_ASYNC_SPAWNS.load(Ordering::Relaxed);
    assert_eq!(
        after_calls,
        before + 1,
        "在途期间多次重喂不得重复 spawn 整篇解析"
    );
    let (pending, queued) = cx.update(|_, cx| {
        let a = app.read(cx);
        let idx = a.model.borrow().active_tab;
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.md_wy_install.pending_full,
            t.payload
                .md_wy_install
                .pending_full_rope
                .as_ref()
                .map(|r| r.to_string()),
        )
    });
    assert!(
        pending.is_some(),
        "首次整篇解析应处于 pending_full 在途标记"
    );
    assert_eq!(queued.as_deref(), Some(c.as_str()), "合并槽应保留最新快照 C");
    let mut done = false;
    for _ in 0..600 {
        b4d2_settle(cx, 1);
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let idx = a.model.borrow().active_tab;
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            let Some(wy) = t.payload.md_wy.as_ref() else {
                return false;
            };
            let w = wy.read(cx);
            w.is_loaded()
                && w.text() == c
                && t.payload.editor.read(cx).value() == c
                && t.payload.md_wy_install.pending_full.is_none()
                && t.payload.md_wy_install.pending_full_rope.is_none()
        });
        if done {
            break;
        }
    }
    assert!(done, "在途任务结束 + 合并 follow-up 后预览应等于编辑区最新全文 C");
    let after_final =
        shell_preview::mdwy::MD_WY_FULL_ROPE_ASYNC_SPAWNS.load(Ordering::Relaxed);
    assert_eq!(
        after_final,
        before + 2,
        "应只产生一次在飞整篇解析 + 一次合并 follow-up（共 2 次 spawn）"
    );
}

/// 1b：旧 early 回调晚到（代号已换代且新 pending_full 已挂）不得把新整篇任务标记清掉，
/// 也不得把旧结果重新 install 进 md_wy。
#[gpui::test]
async fn b4d2_old_early_callback_does_not_clear_newer_pending_full(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let p = b4d2_temp("old-early", "md");
    std::fs::write(&p, "# early\n旧 early 结果不应被装进新预览。\n").unwrap();
    let (early_seq, new_seq) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let idx = app.model.borrow().active_tab;
            app.model.borrow_mut().tabs[idx].payload.file_path = Some(p.clone());
            app.model.borrow_mut().tabs[idx].payload.preview_on = true;
            app.ensure_md_wy(idx, window, cx, false);
            let early_seq = app.md_wy_spawn_early_install(idx, p.clone(), cx);
            let wy = app.model.borrow().tabs[idx]
                .payload
                .md_wy
                .clone()
                .expect("md_wy 应已建");
            let new_seq = wy.update(cx, |w, _| {
                let s = w.next_install_seq();
                w.begin_install(s);
                s
            });
            {
                let mut m = app.model.borrow_mut();
                let t = &mut m.tabs[idx];
                t.payload.md_wy_install.pending_full = Some((new_seq, 0));
                t.payload.md_wy_install.pending_full_rope = Some(Rope::from("newest-followup"));
            }
            (early_seq, new_seq)
        })
    });
    assert_ne!(early_seq, new_seq, "测试前提：旧 early 与新整篇必须不同代号");
    let mut early_cleared = false;
    for _ in 0..400 {
        b4d2_settle(cx, 1);
        early_cleared = cx.update(|_, cx| {
            let a = app.read(cx);
            let idx = a.model.borrow().active_tab;
            a.model.borrow().tabs[idx].payload.md_wy_install.early.is_none()
        });
        if early_cleared {
            break;
        }
    }
    assert!(early_cleared, "旧 early 回调应已到达并清掉自己的 Pending 标记");
    let (loaded, text, pending, queued) = cx.update(|_, cx| {
        let a = app.read(cx);
        let idx = a.model.borrow().active_tab;
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.payload.md_wy.as_ref().unwrap();
        (
            wy.read(cx).is_loaded(),
            wy.read(cx).text().to_string(),
            t.payload.md_wy_install.pending_full,
            t.payload
                .md_wy_install
                .pending_full_rope
                .as_ref()
                .map(|r| r.to_string()),
        )
    });
    assert!(!loaded, "旧 early 代号已过期，不得重新 install_open");
    assert!(text.is_empty(), "旧 early 结果不得写入 md_wy");
    assert_eq!(
        pending,
        Some((new_seq, 0)),
        "旧 early 晚到不得清掉新整篇任务的 pending_full 标记"
    );
    assert_eq!(
        queued.as_deref(),
        Some("newest-followup"),
        "旧 early 晚到不得清掉新任务的合并快照"
    );
    let _ = std::fs::remove_file(&p);
}

/// 2：大 .txt 渐进加载中（loading_lock + prefix 已挂）toggle preview ON，不得把 prefix
/// 同步喂成永久的 md_wy；EOF 解锁后应自动装出全文预览。
#[gpui::test]
async fn b4d2_large_txt_preview_toggled_while_loading_gets_full_text(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let p = b4d2_temp("large-txt-preview", "txt");
    let line = "这是大纯文本加载预览回归的测试行 abcdefghijklmnopqrstuvwxyz\n";
    let content = (0..60_000)
        .map(|i| format!("{i:05} {line}"))
        .collect::<String>();
    assert!(
        content.len() > 4 * 1024 * 1024,
        "测试 txt 应足够大（跨通道背压以确定性停在中途），实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let mut partial = false;
    for _ in 0..2000 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                t.payload.loading_lock
                    && !t.payload.editor.read(cx).value().is_empty()
                    && t.payload.editor.read(cx).value().len() < content.len()
            })
        });
        if partial {
            break;
        }
    }
    assert!(
        partial,
        "应观察到 loading_lock 且首块 prefix 已挂的加载窗口"
    );
    // 加载中开启预览（txt 的 preview_on 初始 false）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let (preview_on, md_some, md_loaded, lock_on) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.preview_on,
            t.payload.md_wy.is_some(),
            t.payload
                .md_wy
                .as_ref()
                .is_some_and(|w| w.read(cx).is_loaded()),
            t.payload.loading_lock,
        )
    });
    assert!(preview_on, "loading 期 toggle 应开启预览");
    assert!(md_some, "应懒建 md_wy 宿主（未加载空壳）");
    assert!(lock_on, "EOF 前 loading_lock 应保持");
    assert!(
        !md_loaded,
        "loading_lock 期不得把 prefix 同步喂成 loaded md_wy"
    );
    let mut done = false;
    for _ in 0..2000 {
        b4d2_settle(cx, 1);
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let Some(t) = m.tabs.get(idx) else {
                return false;
            };
            let ed = t.payload.editor.read(cx);
            !t.payload.loading_lock
                && a.open_finish_count >= 1
                && ed.value() == content
                && t.payload.md_wy.as_ref().is_some_and(|w| {
                    let w = w.read(cx);
                    w.is_loaded() && w.text() == content
                })
        });
        if done {
            break;
        }
    }
    assert!(
        done,
        "大 txt 加载中开启预览后 EOF 应装出全文（不得永久停在 prefix）"
    );
    let _ = std::fs::remove_file(&p);
}

/// 3：手动 toggle ON 大 md 异步 live2 空壳：创建即只读（loading 期输入/粘贴无 op、
/// 不置脏、焦点留源码）；加载完成解锁可编辑并聚焦 live2；加载中 toggle OFF 恢复焦点回
/// 源码、清理 live2/脏/恢复字段且后台迟到结果不复活。
#[gpui::test]
async fn b4d2_live_async_shell_readonly_focus_and_cancel(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1000.), px(800.)));
    b4d2_settle(cx, 3);
    let p = b4d2_temp("live-async", "md");
    let content = b4d2_large_doc("live", 600 * 1024);
    assert!(content.len() >= 512 * 1024, "测试 md 应 ≥512KB");
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let mut ready = false;
    for _ in 0..800 {
        b4d2_settle(cx, 1);
        ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                t.payload.editor.read(cx).value() == content
                    && t.live_open_pending.is_none()
                    && t.live2.as_ref().is_some_and(|l| {
                        let l = l.read(cx);
                        l.is_loaded() && l.is_editable()
                    })
                    && t.payload.md_wy.as_ref().is_some_and(|w| {
                        let w = w.read(cx);
                        w.is_loaded() && w.text() == content
                    })
            })
        });
        if ready {
            break;
        }
    }
    assert!(ready, "大 md 打开后 live2/md_wy 应就绪");
    // 退回源码态（复用右栏已加载 md_wy 的前提）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b4d2_settle(cx, 8);
    let source_ready = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs.get(idx).is_some_and(|t| {
            !t.live_edit
                && t.live2.is_none()
                && !t.payload.editor.read(cx).is_readonly()
                && t.payload
                    .md_wy
                    .as_ref()
                    .is_some_and(|w| w.read(cx).is_loaded())
        })
    });
    assert!(source_ready, "toggle OFF 后应回源码态且 md_wy 仍 loaded");

    // Phase A：复用路径（reuse）手动 toggle ON → 立即只读空壳 + 焦点留源码。
    let reuse_before = crate::app::preview::LIVE_ON_MD_WY_REUSE.load(Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    let (live, source_fh) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let live = t.live2.clone().expect("manual toggle ON 应建 live2 空壳");
        assert!(t.live_edit, "应进入 live 态");
        assert!(!live.read(cx).is_loaded(), "异步空壳加载期不应 loaded");
        assert!(
            !live.read(cx).is_editable(),
            "异步空壳创建即应只读（禁止输入/粘贴）"
        );
        let src = t.payload.editor.read(cx);
        (live, gpui::Focusable::focus_handle(src, cx))
    });
    // loading 期尝试粘贴/程序化编辑：只读门控应拒绝、不产生 op、不置脏。
    cx.update(|window, cx| {
        live.update(cx, |w, wcx| {
            assert!(
                !w.paste_text(window, "LOADING_INPUT", wcx),
                "只读空壳 paste_text 应被拒绝"
            );
            w.replace_range(0..0, "LOADING_INPUT", wcx);
        });
    });
    let (text_empty, live2_dirty, tab_dirty, focus_on_source) = cx.update(|window, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            live.read(cx).text().is_empty(),
            t.live2_dirty,
            t.payload.dirty,
            window.focused(cx).as_ref() == Some(&source_fh),
        )
    });
    assert!(text_empty, "loading 期输入/粘贴不得写入空壳");
    assert!(!live2_dirty, "loading 期输入不得置 live2_dirty");
    assert!(!tab_dirty, "loading 期输入不得置 tab dirty");
    assert!(focus_on_source, "loading 期焦点应留在源码编辑区而非空壳");
    // 泵到安装完成：editable=true、内容==全文、焦点归还 live2。
    let mut loaded = false;
    for _ in 0..800 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        loaded = cx.update(|_, cx| live.read(cx).is_loaded());
        if loaded {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            break;
        }
    }
    assert!(loaded, "reuse 异步 live2 应在后台装配完成后 loaded");
    let reuse_after = crate::app::preview::LIVE_ON_MD_WY_REUSE.load(Ordering::Relaxed);
    assert_eq!(reuse_after, reuse_before + 1, "应命中 md_wy Doc 复用路径");
    let (editable, live_text, focus_on_live) = cx.update(|window, cx| {
        let live_fh = gpui::Focusable::focus_handle(live.read(cx), cx);
        (
            live.read(cx).is_editable(),
            live.read(cx).text().to_string(),
            window.focused(cx).as_ref() == Some(&live_fh),
        )
    });
    assert!(editable, "安装完成后应解锁可编辑");
    assert_eq!(live_text, content, "安装完成后 live2 内容应 == 全文");
    assert!(focus_on_live, "安装完成后应把焦点归还 live2");

    // 回到源码态，准备测加载中 toggle OFF 取消。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    b4d2_settle(cx, 8);
    assert!(
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs
                .get(idx)
                .is_some_and(|t| !t.live_edit && t.live2.is_none())
        }),
        "应已退回源码态"
    );

    // Phase B：toggle ON 后立即 toggle OFF（加载窗口内取消）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.preview_toggle_live_test(window, cx);
            let (has_host, editable, loaded) = {
                let m = app.model.borrow();
                let t = &m.tabs[idx];
                let live = t.live2.clone().expect("ON 应建异步空壳");
                (
                    t.live_edit,
                    live.read(cx).is_editable(),
                    live.read(cx).is_loaded(),
                )
            };
            assert!(has_host && !editable && !loaded, "加载中取消前应为只读未加载空壳");
            app.preview_toggle_live_test(window, cx);
        });
    });
    let (live_edit_off, live2_none, live2_dirty_off, tab_dirty_off) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.live_edit,
                t.live2.is_none(),
                t.live2_dirty,
                t.payload.dirty,
            )
        });
    assert!(live_edit_off == false && live2_none, "加载中 OFF 应立即退出 live 并清 live2");
    assert!(!live2_dirty_off && !tab_dirty_off, "取消后不得残留脏状态");
    let mut cancelled = false;
    for _ in 0..200 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cancelled = cx.update(|window, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            let ed = t.payload.editor.read(cx);
            let fh = gpui::Focusable::focus_handle(ed, cx);
            t.live_open_pending.is_none()
                && !t.live_focus_restore
                && t.live_focus_restore_old_live2.is_none()
                && t.live_focus_restore_old_md_wy.is_none()
                && !t.live_edit
                && t.live2.is_none()
                && !ed.is_readonly()
                && window.focused(cx).as_ref() == Some(&fh)
        });
        if cancelled {
            break;
        }
    }
    assert!(
        cancelled,
        "加载中取消后应清理恢复字段、解锁源码并归还焦点到源码编辑区"
    );
    let (src_unchanged, still_clean) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value() == content,
            t.live2.is_none() && !t.live_edit && !t.payload.dirty,
        )
    });
    assert!(src_unchanged && still_clean, "取消后后台迟到结果不得复活 live2 或改源码");

    // Phase C：清掉 md_wy 后手动 ON 走 open_from_rope 异步分支，同样只读空壳→安装后解锁。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    assert!(
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs
                .get(idx)
                .is_some_and(|t| t.payload.md_wy.is_none() && !t.payload.preview_on)
        }),
        "preview OFF 应清 md_wy（走 open_from_rope 分支）"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    let (live2_shell, loaded_now, editable_now) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let live = t.live2.clone().expect("ON 应建 open_from_rope 空壳");
        (
            live.clone(),
            live.read(cx).is_loaded(),
            live.read(cx).is_editable(),
        )
    });
    assert!(
        !loaded_now && !editable_now,
        "open_from_rope 异步空壳创建即应只读且未加载"
    );
    let mut loaded2 = false;
    for _ in 0..800 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        loaded2 = cx.update(|_, cx| live2_shell.read(cx).is_loaded());
        if loaded2 {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            break;
        }
    }
    assert!(loaded2, "open_from_rope 异步 live2 应在后台完成后 loaded");
    let (editable2, text2, focus2) = cx.update(|window, cx| {
        let fh = gpui::Focusable::focus_handle(live2_shell.read(cx), cx);
        (
            live2_shell.read(cx).is_editable(),
            live2_shell.read(cx).text().to_string(),
            window.focused(cx).as_ref() == Some(&fh),
        )
    });
    assert!(editable2, "安装完成后 open_from_rope 实例也应解锁可编辑");
    assert_eq!(text2, content, "open_from_rope 安装内容应 == 全文");
    assert!(focus2, "安装完成后焦点应归还 live2");
    let _ = std::fs::remove_file(&p);
}

/// 1c：旧 early 回调晚到与新整装（full swap）交错：新整装已装入全文后，旧 early 结果
/// 不得把 md_wy 覆盖回旧内容，也不得把 `done` 标记改回旧在途态。
#[gpui::test]
async fn b4d2_old_early_callback_after_new_full_swap_keeps_new_text(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let p = b4d2_temp("old-early-new-full", "md");
    std::fs::write(&p, "# early\nOLD_EARLY_SHOULD_NOT_WIN\n").unwrap();
    let new_full = "# NEW_FULL\n新整装全文应保持。\n";
    let (early_seq, new_seq) = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let idx = app.model.borrow().active_tab;
            let editor = {
                let mut m = app.model.borrow_mut();
                let t = &mut m.tabs[idx];
                t.payload.file_path = Some(p.clone());
                t.payload.preview_on = true;
                t.payload.loading_lock = false;
                t.payload.editor.clone()
            };
            editor.update(cx, |ed, _| ed.set_text(new_full));
            app.ensure_md_wy(idx, window, cx, false);
            let early_seq = app.md_wy_spawn_early_install(idx, p.clone(), cx);
            let wy = app.model.borrow().tabs[idx]
                .payload
                .md_wy
                .clone()
                .expect("md_wy 应已建");
            let new_seq = wy.update(cx, |w, _| {
                let s = w.next_install_seq();
                w.begin_install(s);
                s
            });
            let result = markdown_wysiwyg::WyEditor::open_from_str(new_full.into());
            shell_preview::mdwy::md_wy_install_full_swap(
                &app.model,
                idx,
                &wy,
                result,
                new_seq,
                cx,
            );
            (early_seq, new_seq)
        })
    });
    assert_ne!(early_seq, new_seq, "测试前提：旧 early 与新整装必须不同代号");
    let mut early_cleared = false;
    for _ in 0..400 {
        b4d2_settle(cx, 1);
        early_cleared = cx.update(|_, cx| {
            let a = app.read(cx);
            let idx = a.model.borrow().active_tab;
            let m = a.model.borrow();
            !matches!(
                m.tabs[idx].payload.md_wy_install.early,
                Some(crate::app::MdWyEarly::Pending { .. })
            )
        });
        if early_cleared {
            break;
        }
    }
    assert!(early_cleared, "旧 early 后台回调应已到达并收尾");
    let (loaded, text, pending, pending_rope) = cx.update(|_, cx| {
        let a = app.read(cx);
        let idx = a.model.borrow().active_tab;
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let wy = t.payload.md_wy.as_ref().unwrap().read(cx);
        (
            wy.is_loaded(),
            wy.text().to_string(),
            t.payload.md_wy_install.pending_full,
            t.payload.md_wy_install.pending_full_rope.is_some(),
        )
    });
    assert!(loaded, "md_wy 应保持 loaded");
    assert_eq!(text, new_full, "旧 early 晚到不得覆盖新整装全文");
    assert_eq!(pending, None, "新整装后 pending_full 应保持清空");
    assert!(!pending_rope, "不应残留合并快照");
    let _ = std::fs::remove_file(&p);
}

/// 1d：`abort_pending_live` 仅处理 pending tab——对非 pending 同路径既有 tab 必须 no-op
/// （不得清 live2_restore / md_restore_pending / search_scan）。
#[gpui::test]
async fn b4d2_abort_pending_live_noop_for_non_pending_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        let t = &mut m.tabs[idx];
        assert!(t.live_open_pending.is_none(), "脚手架：初始 tab 非 pending");
        t.payload.live2_restore = Some(5);
        t.payload.md_restore_pending = Some((7, 0));
        m.search_scan = Some(std::rc::Rc::new(shell_scan::SidebarSearchScan::default()));
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.abort_pending_live_to_source(idx, cx));
    });
    let (live_restore, md_pending, scan_some) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.live2_restore,
            t.payload.md_restore_pending,
            m.search_scan.is_some(),
        )
    });
    assert_eq!(live_restore, Some(5), "非 pending tab 的 live2_restore 不得被清");
    assert_eq!(
        md_pending,
        Some((7, 0)),
        "非 pending tab 的 md_restore_pending 不得被清"
    );
    assert!(scan_some, "非 pending tab 调用不得清搜索缓存");
}

/// 2b：保存/另存以权威全文为准——大 md pending 期（EOF 后 loading_lock=false，md_wy 仅
/// prefix，源码为全文）写盘必须是源码全文而非 prefix；全屏预览滞后时写源码最新全文；
/// `loading_lock` 期仍拒绝保存且不改磁盘。
#[gpui::test]
async fn b4d2_pending_prefix_and_fullscreen_lag_save_use_source_full_text(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    b4d2_settle(cx, 3);
    let full = b4d2_large_doc("save-full", 600 * 1024);
    let prefix: String = full.chars().take(full.chars().count() / 4).collect();
    assert!(
        prefix.len() > 0 && prefix.len() < full.len(),
        "夹具应有非空 prefix 且短于全文"
    );
    let p = b4d2_temp("pending-prefix-save", "md");
    std::fs::write(&p, "disk-old\n").unwrap();
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);

    // —— 大 md pending 期（EOF 后 loading_lock=false，md_wy 仅 prefix，源码为全文）——
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let shell = cx.new(|cx| markdown_wysiwyg::WyEditor::new(window, cx));
            let editor = app.model.borrow().tabs[idx].payload.editor.clone();
            editor.update(cx, |ed, _| ed.set_text(&full));
            app.ensure_md_wy(idx, window, cx, false);
            let wy = app.model.borrow().tabs[idx]
                .payload
                .md_wy
                .clone()
                .expect("md_wy 应已建");
            wy.update(cx, |w, _| w.set_source_text(&prefix));
            let mut m = app.model.borrow_mut();
            let t = &mut m.tabs[idx];
            t.payload.file_path = Some(p.clone());
            t.payload.preview_on = true;
            t.payload.preview_fullscreen = false;
            t.payload.readonly_preview = false;
            t.payload.loading_lock = false;
            t.payload.dirty = true;
            t.live_edit = true;
            t.live2 = Some(shell);
            t.begin_live_open_pending();
        });
    });
    b4d2_settle(cx, 2);
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        assert!(
            matches!(
                t.active_text_surface(&*cx),
                shell_core::model::ActiveTextSurface::WyEditor(v)
                    if v.role == shell_core::model::WySurfaceRole::PendingReadonly
            ),
            "脚手架：pending 期活动面应为只读 md_wy（prefix）"
        );
        assert_eq!(
            m.tab_effective_text(idx, &*cx),
            full,
            "pending 期有效文本必须回退权威源码全文而非 prefix"
        );
    });
    let saved = cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(saved, "pending 期保存应成功（写权威源码全文）");
    assert_eq!(
        std::fs::read(&p).unwrap(),
        full.as_bytes(),
        "pending 期保存写盘必须是源码全文而非 prefix"
    );
    let dirty_after = cx.update(|_, cx| app.read(cx).model.borrow().tabs[idx].payload.dirty);
    assert!(!dirty_after, "写入全文后应清 dirty");

    // 另存为同样写全文而非 prefix。
    let p_as = b4d2_temp("pending-prefix-save-as", "md");
    cx.update(|_, cx| {
        app.read(cx).model.borrow_mut().tabs[idx].payload.dirty = true;
    });
    let (_, target) = cx.update(|_, cx| {
        app.read(cx)
            .save_tab_as_target(idx, cx)
            .expect("应生成另存为快照")
    });
    let ok_as = cx.update(|_, cx| {
        app.update(cx, |app, cx| app.finish_save_tab_as(target, &p_as, cx))
    });
    assert!(ok_as, "pending 期另存为应成功");
    assert_eq!(
        std::fs::read(&p_as).unwrap(),
        full.as_bytes(),
        "pending 期另存为写盘必须是源码全文而非 prefix"
    );

    // —— 全屏预览 md_wy 滞后（旧 prefix）时保存源码最新全文 ——
    let latest = format!("{full}\nSOURCE_TAIL_LATEST\n");
    let p_fullscreen = b4d2_temp("fullscreen-lag-save", "md");
    std::fs::write(&p_fullscreen, "old-on-disk\n").unwrap();
    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        let t = &mut m.tabs[idx];
        t.cancel_live_open_pending();
        t.live_edit = false;
        t.live2 = None;
        t.payload.loading_lock = false;
        t.payload.preview_on = true;
        t.payload.preview_fullscreen = true;
        t.payload.readonly_preview = false;
        t.payload.file_path = Some(p_fullscreen.clone());
        t.payload.dirty = true;
    });
    let editor = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx].payload.editor.clone()
    });
    cx.update(|_, cx| {
        editor.update(cx, |ed, _| ed.set_text(&latest));
    });
    cx.update(|_, cx| {
        app.read(cx).model.borrow_mut().tabs[idx].payload.dirty = true;
    });
    b4d2_settle(cx, 2);
    cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        assert!(
            matches!(
                t.active_text_surface(&*cx),
                shell_core::model::ActiveTextSurface::WyEditor(v)
                    if v.role == shell_core::model::WySurfaceRole::PreviewReadonly
            ),
            "脚手架：全屏预览活动面应为只读 md_wy"
        );
        assert_eq!(
            m.tab_effective_text(idx, &*cx),
            latest,
            "全屏预览滞后时有效文本必须取源码最新全文"
        );
    });
    let saved_fs =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(saved_fs, "全屏预览滞后保存应成功");
    assert_eq!(
        std::fs::read(&p_fullscreen).unwrap(),
        latest.as_bytes(),
        "全屏预览滞后时保存必须写源码最新全文而非旧 md_wy"
    );
    let dirty_fs = cx.update(|_, cx| app.read(cx).model.borrow().tabs[idx].payload.dirty);
    assert!(!dirty_fs, "全屏预览保存后应清 dirty");

    // —— loading_lock 期仍拒绝保存/另存且不写盘 ——
    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        m.tabs[idx].payload.loading_lock = true;
        m.tabs[idx].payload.dirty = true;
    });
    let disk_before = std::fs::read(&p_fullscreen).unwrap();
    let effective_locked =
        cx.update(|_, cx| app.read(cx).model.borrow().tab_effective_text(idx, &*cx));
    assert!(effective_locked.is_empty(), "loading_lock 期有效文本防御返回空串");
    let locked_save =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(!locked_save, "loading_lock 期保存必须拒绝");
    let locked_as =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab_as(idx, window, cx)));
    assert!(!locked_as, "loading_lock 期另存为必须拒绝");
    assert_eq!(
        std::fs::read(&p_fullscreen).unwrap(),
        disk_before,
        "加载锁期拒绝保存不得改磁盘"
    );
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&p_as);
    let _ = std::fs::remove_file(&p_fullscreen);
}
