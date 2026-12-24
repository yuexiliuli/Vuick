/// 外部文件拖放（OS FileDrop）：拖动文件到窗口并松手应打开文件，
/// 多个文件逐个开选项卡，且激活最后拖入的文件。
#[gpui::test]
async fn external_file_drop_opens_tabs(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..5 {
        cx.run_until_parked();
    }

    let f1 = std::env::temp_dir().join("gpui-drop-a.txt");
    let f2 = std::env::temp_dir().join("gpui-drop-b.txt");
    std::fs::write(&f1, "AAA").unwrap();
    std::fs::write(&f2, "BBB").unwrap();
    let pos = gpui::Point::new(px(480.), px(700.));

    // 模拟资源管理器拖放文件的完整事件序列
    cx.simulate_event(gpui::FileDropEvent::Entered {
        position: pos,
        paths: gpui::ExternalPaths(vec![f1.clone(), f2.clone()].into_iter().collect()),
    });
    cx.simulate_event(gpui::FileDropEvent::Pending { position: pos });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: pos });
    for _ in 0..5 {
        cx.run_until_parked();
    }

    let (tabs, active_content) = cx.update(|_w, cx| {
        let a = app.read(cx);
        (
            a.model.borrow().tabs.len(),
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string(),
        )
    });
    assert_eq!(tabs, 3, "拖入 2 个文件后应比初始多 2 个选项卡，实际={tabs}");
    assert_eq!(active_content, "BBB", "激活选项卡应载入最后拖入的文件内容");
    let _ = std::fs::remove_file(&f1);
    let _ = std::fs::remove_file(&f2);
}

/// 无法读取内容的文件（非 UTF-8）：状态置为失败，并推送一条可关闭的提示通知。
#[gpui::test]
async fn unreadable_file_shows_notification(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join("gpui-unreadable-test.bin");
    std::fs::write(&p, [0xFF, 0xFE, 0x00, 0xD8, 0x80, 0x00]).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (status_ok, tabs_before) = cx.update(|_w, cx| {
        let a = app.read(cx);
        (a.model.borrow().status_ok, a.model.borrow().tabs.len())
    });
    assert!(!status_ok, "打开非 UTF-8 文件应置状态为失败");
    let count = cx.update(|_window, cx| app.read(cx).notifications.len());
    assert_eq!(count, 1, "打开失败应推送一条通知");
    let tabs_after = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
    assert_eq!(tabs_after, tabs_before, "打开失败不应新增空白标签页");
    // 5 秒后应自动消失（推进模拟时钟 6 秒）
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let count2 = cx.update(|_window, cx| app.read(cx).notifications.len());
    assert_eq!(count2, 0, "6 秒后打开失败通知应已自动消失");
    let _ = std::fs::remove_file(&p);
}

/// 大二进制（>128KB 走后台分块路径）：非 UTF-8 必须同样弹失败通知，
/// 绝不「打开」成只剩少量合法前缀的乱码页（回归：异步分块路径曾静默吞尾）。
#[gpui::test]
async fn large_binary_shows_notification(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }

    let p = std::env::temp_dir().join("gpui-binary-large.bin");
    // 200_000 字节 > OPEN_ASYNC_MIN_BYTES(128KB) → 强制走 ChunkReader 异步分块路径
    std::fs::write(&p, vec![0xFF; 200_000]).unwrap();
    let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    // 异步分块读取需多轮推进（读盘→通道→主线程装配）
    for _ in 0..30 {
        cx.run_until_parked();
    }

    let (status_ok, tabs_after, active_content) = cx.update(|_w, cx| {
        let a = app.read(cx);
        (
            a.model.borrow().status_ok,
            a.model.borrow().tabs.len(),
            if a.model.borrow().tabs.is_empty() {
                None
            } else {
                Some(
                    a.model.borrow().tabs[a.model.borrow().active_tab]
                        .payload
                        .editor
                        .read(cx)
                        .value()
                        .to_string(),
                )
            },
        )
    });
    assert!(!status_ok, "大二进制（非 UTF-8）应置状态为失败");
    let count = cx.update(|_window, cx| app.read(cx).notifications.len());
    assert_eq!(count, 1, "打开大二进制失败应推送一条通知");
    // 大路径先建选项卡再异步失败：选项卡保留但必须为空（未挂任何非法内容）。
    assert_eq!(tabs_after, tabs_before + 1, "大文件先建选项卡再失败");
    assert_eq!(
        active_content.as_deref(),
        Some(""),
        "编辑区不得装入非法内容（乱码前缀）"
    );
    let _ = std::fs::remove_file(&p);
}

/// 大文档 Markdown 预览冒烟测试：上千行也应能渲染（走虚拟化列表），不 panic。
#[gpui::test]
async fn large_markdown_preview_renders(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join("gpui-large-md.md");
    let mut doc = String::new();
    for i in 1..=800 {
        doc.push_str(&format!("## 标题 {i}\n"));
    }
    std::fs::write(&p, &doc).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let (preview_on, content_lines, tabs) = cx.update(|_w, cx| {
        let a = app.read(cx);
        (
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .preview_on,
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string()
                .lines()
                .count(),
            a.model.borrow().tabs.len(),
        )
    });
    assert!(preview_on, "md 文件打开应自动开启预览");
    assert_eq!(content_lines, 800, "内容应完整载入 800 行");
    assert_eq!(tabs, 2, "打开成功应新增一个标签页（初始 1 + 1）");
    // 切换预览数次后再渲染多帧，确认虚拟化列表路径稳定
    for _ in 0..2 {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                let idx = app.model.borrow().active_tab;
                app.toggle_preview_for_tab(idx, window, cx);
            });
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
    }
    let still_preview = cx.update(|_w, cx| app.read(cx).show_preview());
    assert!(still_preview);
    let _ = std::fs::remove_file(&p);
}

/// Markdown 预览同步（A4：逐键增量桥）——编辑触发 `Edited` 后，右栏 WyEditor 预览
/// 立即（同步重放，非后台扫描）跟随编辑区，恒与编辑区逐字节一致。MD 分支已脱离
/// MarkdownPreview（不再喂 `md_preview`），此测试验证统一组件才是真正的「预览」。
#[gpui::test]
async fn preview_syncs_content_after_edit(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join("gpui-bgpreview.md");
    std::fs::write(&p, "# 初始标题\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    // 打开即默认进入 WYSIWYG：退出到源码态（本用例聚焦源码编辑区粘贴、验证预览随
    // 源码编辑增量跟随；WYSIWYG 模式下 `editor_focus_handle` 指向 live2、预预览已隐藏）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let preview_text = |cx: &mut VisualTestContext| {
        cx.update(|_w, cx| {
            let a = app.read(cx);
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default()
        })
    };
    let t0 = preview_text(cx);
    assert!(
        t0.contains("初始标题"),
        "打开时预览应含初始标题（md_wy 同步喂源），实际 {t0:?}"
    );

    // 真实编辑：粘贴触发 InputEvent::Change → 增量桥同步重放。
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("新增段落".to_string()));
    cx.dispatch_action(Paste);
    for _ in 0..30 {
        cx.run_until_parked();
    }
    let (t1, e1) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let t = &a.model.borrow().tabs[a.model.borrow().active_tab];
        (
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert!(
        t1.contains("新增段落"),
        "编辑后预览应跟随新内容（增量桥），实际 {t1:?}"
    );
    assert_eq!(t1, e1, "预览应与编辑区逐字节一致");
    let _ = std::fs::remove_file(&p);
}

/// 快速连续两次编辑：增量桥是同步逐键重放（无后台轮次/代次之争），最终预览必
/// 收敛 = 编辑区（含两次编辑内容），不可能被旧轮覆盖。
#[gpui::test]
async fn preview_sync_rapid_edits_converges_without_stale_override(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join("gpui-bgpreview2.md");
    std::fs::write(&p, "A\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    // 打开即默认进入 WYSIWYG：退出到源码态（本用例聚焦源码编辑区连贴两次、验证预览
    // 逐键跟随；WYSIWYG 模式下 `editor_focus_handle` 指向 live2）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
    });
    // 连续两次快速编辑（无去抖间隔——桥无去抖，逐键即同步）。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("B".to_string()));
    cx.dispatch_action(Paste);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("C".to_string()));
    cx.dispatch_action(Paste);
    for _ in 0..30 {
        cx.run_until_parked();
    }
    let (t, e) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let t = &a.model.borrow().tabs[a.model.borrow().active_tab];
        (
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert!(
        t.contains("C") && t.contains("B"),
        "最终预览应含两次编辑内容（收敛到最新），实际 {t:?}"
    );
    assert_eq!(t, e, "预览应与编辑区一致");
    let _ = std::fs::remove_file(&p);
}

/// #4 回归：编辑同步的行/字数改用 Rope 的 O(1) 计数（每键不再物化全文），
/// 数值必须与旧 `str::lines()/chars()` 语义一致——在真实编辑（粘贴触发
/// `InputEvent::Change`）后与 `editor.value()` 的 str 推导值逐项比对。
#[gpui::test]
async fn editing_updates_line_char_counts_via_rope(cx: &mut TestAppContext) {
    fn assert_counts(cx: &mut VisualTestContext, app: &gpui::Entity<EditorApp>, what: &str) {
        let (lc, cc, expected_lc, expected_cc) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let t = &a.model.borrow().tabs[a.model.borrow().active_tab];
            let val = t.payload.editor.read(cx).value();
            (
                t.payload.line_count,
                t.payload.char_count,
                val.lines().count().max(1),
                val.chars().count(),
            )
        });
        assert_eq!(lc, expected_lc, "{what}：行数应与 str::lines() 一致");
        assert_eq!(cc, expected_cc, "{what}：字数应与 str::chars() 一致");
    }
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join("gpui-counts.txt");
    std::fs::write(&p, "第一行\n第二行\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_counts(cx, &app, "打开文件后");
    // 真实编辑：粘贴触发 InputEvent::Change → 走新的 Rope O(1) 计数
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("第三行".to_string()));
    cx.dispatch_action(Paste);
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_counts(cx, &app, "粘贴编辑后");
    // 再粘贴带换行的内容，行数应增加且仍与 str 语义一致
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("A\nB".to_string()));
    cx.dispatch_action(Paste);
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_counts(cx, &app, "粘贴多行后");
    let _ = std::fs::remove_file(&p);
}

/// 基准：编辑大文档时「每键同步行/字数」的代价——旧逻辑每键物化全文 +
/// `lines()/chars()` 全量扫描（16 万行约产生 3 次 O(n) + 一次 6MB 副本，编辑卡顿主因），
/// 新逻辑走 Rope 的 O(1) 计数零物化。打印、不构成断言；`--ignored` 运行。
#[test]
#[ignore]
fn bench_edit_sync_counts_old_materialize_vs_rope() {
    use editor::rope_ext::RopeExt;
    use ropey::Rope;
    use std::time::Instant;
    let line = "普通段落内容 alpha beta 关键字 shanghai 你好\n";
    let mut doc = String::with_capacity(line.len() * 160_000);
    for _ in 0..160_000 {
        doc.push_str(line);
    }
    let rope = Rope::from(doc.as_str());
    let runs = 60usize;
    // 旧：value() 物化（6MB 副本）+ lines().count() + chars().count()
    let t0 = Instant::now();
    let mut sink = 0usize;
    for _ in 0..runs {
        let v: gpui::SharedString = doc.clone().into();
        let lc = v.lines().count().max(1);
        let cc = v.chars().count();
        sink = sink.wrapping_add(lc + cc);
    }
    let old = t0.elapsed();
    // 新：Rope 的 O(1) 计数（len_chars / lines_len / byte），零物化
    let t1 = Instant::now();
    let mut sink2 = 0usize;
    for _ in 0..runs {
        let lines = rope.lines_len();
        let lc = if rope.len() > 0 && rope.byte(rope.len() - 1) == b'\n' {
            lines - 1
        } else {
            lines
        };
        let cc = rope.len_chars();
        sink2 = sink2.wrapping_add(lc.max(1) + cc);
    }
    let new_ = t1.elapsed();
    assert_eq!(sink, sink2, "新旧计数的结果必须一致");
    println!(
        "编辑每键行/字计数（{} 行 × {runs} 次）：旧(物化 6MB+lines+chars)={}ms, 新(Rope O(1))={}ms（提升 {:.1}x）",
        160_000,
        old.as_millis(),
        new_.as_millis(),
        old.as_secs_f64() / new_.as_secs_f64().max(1e-9),
    );
}

/// 基准：大文档预览同步里 `scan_blocks` 的代价（#4 把它从 UI 线程挪到后台）。
/// 打印、不构成断言；`--ignored` 运行。
#[test]
#[ignore]
fn bench_preview_sync_scan_blocks_off_ui_thread() {
    use std::time::Instant;
    let block = "# 章节标题\n\n正文段落 alpha beta 关键字 shanghai\n\n- 列表项\n\n```rust\nlet x = 1;\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let mut doc = String::with_capacity(block.len() * 12000);
    for _ in 0..12000 {
        doc.push_str(block);
    }
    // 旧路径 UI 线程同步成本 = value().to_string() + scan_blocks（都占 UI）
    let t0 = Instant::now();
    let idx = markdown::scan_blocks(&doc);
    let scan = t0.elapsed();
    // 新路径 UI 线程只做快照（value() 的 SharedString 物化），scan_blocks 在后台
    let t1 = Instant::now();
    let _ = std::hint::black_box(gpui::SharedString::from(doc.clone()));
    let snap = t1.elapsed();
    println!(
        "大文档预览同步（{} 行 / {} MB，{} 块）：scan_blocks={}ms（已转后台不占 UI），UI 快照仅 {}ms",
        doc.lines().count(),
        doc.len() / 1024 / 1024,
        idx.blocks.len(),
        scan.as_millis(),
        snap.as_millis(),
    );
}

/// 回归：首次在新选项卡编辑内容后打开预览，预览应默认换行
/// （不出现单行横向滚动），与「md 文件打开即换行」一致。
#[gpui::test]
async fn preview_defaults_to_wrap_after_edit_then_toggle(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }

    // 初始空选项卡（未命名）里输入一段超长内容
    let long_text = "这是一个比较长的段落".repeat(60);
    cx.update(|_, cx| {
        let idx = app.read(cx).model.borrow().active_tab;
        let ed = app.read(cx).model.borrow().tabs[idx].payload.editor.clone();
        ed.update(cx, |ed, _| ed.set_text(&long_text));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }

    // 打开预览
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let active_idx = app.model.borrow().active_tab;
            app.toggle_preview_for_tab(active_idx, window, cx)
        });
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }

    let wrap = cx.update(|_w, cx| {
        let a = app.read(cx);
        // P4-2：预览统一 WyEditor 恒换行（`MarkdownPreview::is_wrap` 已删）。
        a.model.borrow().tabs[a.model.borrow().active_tab]
            .payload
            .md_wy
            .is_some()
    });
    assert!(wrap, "编辑内容后首次打开预览应默认唤出统一换行预览宿主");
}

/// 语法高亮回归：打开 rust 文件，解析在后台异步进行（不卡 UI / 不 panic），
/// 推进时钟超过防抖后解析落地并触发重渲染，编辑器区正常、内容完整载入。
#[gpui::test]
async fn opens_rust_file_highlight_async_no_hang(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join("gpui-syntax-async.rs");
    let mut src = String::from(
        "fn main() {\n    // 注释\n    let s = \"hello\";\n    println!(\"{} 世界\", s);\n}\n",
    );
    src.push_str(&"// filler line\n".repeat(600));
    std::fs::write(&dir, &src).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    for _ in 0..6 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
    }
    // 推进超过解析防抖（150ms），后台解析落地 → 触发重渲染
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    for _ in 0..8 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
    }
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("editor-area").is_some(),
        "打开 rust 后编辑区应正常渲染"
    );
    assert_eq!(
        cx.update(|_w, cx| {
            app.read(cx).model.borrow().tabs[app.read(cx).model.borrow().active_tab]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string()
        }),
        src,
        "rust 文件内容应完整载入"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 回归：>1MB 文本文件走「后台打开」流水线——`open_file` 立即返回（编辑器仍为空、
/// 不在 UI 线程同步读+统计），随后后台线程装配出完整内容（字节级一致）。同时
/// 防「打开耗时随文件体积线性冻住 UI」这一性质被后续改动破坏。
#[gpui::test]
async fn opens_large_text_file_asynchronously(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-open-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let line = "x".repeat(80);
    let content = (0..20_000)
        .map(|i| format!("{line} {i:07}\n"))
        .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试文件应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    let tabs_before = cx.update(|_, cx| app.read(cx).model.borrow().tabs.len());

    // 打开应**立即返回**且编辑器仍为空（内容由后台线程装配，不阻塞 UI）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let empty_after_open = cx.update(|_, cx| {
        let a = app.read(cx);
        a.model.borrow().tabs[a.model.borrow().active_tab]
            .payload
            .editor
            .read(cx)
            .value()
            .is_empty()
    });
    assert!(
        empty_after_open,
        "大文件应异步打开：open_file 返回时编辑器应为空"
    );

    // 驱动后台任务 + 装配，直到内容字节级一致。
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let tab = &a.model.borrow().tabs[a.model.borrow().active_tab];
            tab.payload.editor.read(cx).value() == content
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 300 {
            panic!("大文件后台打开超时：{} 帧未装配完成", frames);
        }
    }
    assert_eq!(
        cx.update(|_, cx| app.read(cx).model.borrow().tabs.len()),
        tabs_before + 1,
        "大文件打开应新增一个选项卡"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 回归：>128KB 的 Markdown 走「两段式打开」**完整流程**——快段（defer）即时挂载
/// 编辑器内容，慢段后台并行 行宽统计 + scan_blocks 后补齐滚动条统计与预览索引。
/// 断言两段各执行 1 次（open_fast_count/open_finish_count）、编辑器内容字节级一致、
/// 预览块索引就绪、打开状态成功。
#[gpui::test]
async fn opens_large_markdown_full_flow(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-flow-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..3000)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试文件应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            tab.payload.editor.read(cx).value() == content
                && tab
                    .payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 300 {
            panic!("大 md 完整流程超时：{} 帧", frames);
        }
    }
    let (fast_count, finish_count, wy_loaded, status_ok) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        (
            a.open_fast_count,
            a.open_finish_count,
            a.model.borrow().tabs[i]
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false),
            a.model.borrow().status_ok,
        )
    });
    assert_eq!(fast_count, 1, "两段式快段应执行 1 次");
    assert_eq!(finish_count, 1, "两段式慢段应执行 1 次");
    assert!(wy_loaded, "右栏 WyEditor 预览应装配完成");
    assert!(status_ok, "打开状态应成功");
    let _ = std::fs::remove_file(&dir);
}

/// 回归：大 Markdown 两段式打开在 EOF 整篇换装**之前**按最终行数校正软换行。
/// 首块（6k-10k 行 ≤ 30000）曾开启 wrap；整篇 >30000 行换装时若仍开着，
/// `reset_document_impl → resync_list → wrap_sync_after_rows` 会逐可视行估算换行
/// 段数（23MB/64 万行 debug 实测 ~19s 主线程卡顿）。最终态必须关闭 wrap。
#[gpui::test]
async fn large_markdown_disables_soft_wrap_before_full_swap(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-wrap-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..40_000)
        .map(|i| format!("- item {i} abcdefghijklmnopqrstuvwxyz\n"))
        .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试文件应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            tab.payload.editor.read(cx).value() == content
                && tab
                    .payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 500 {
            panic!("大 md 换装超时：{} 帧", frames);
        }
    }
    let (line_count, wrap_enabled) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
        (ed.line_count(), ed.test_wrap_enabled())
    });
    assert!(
        line_count > config::limits::EDITOR_WRAP_MAX_LINES as usize,
        "测试文档应超过换行阈值，实际 {line_count} 行"
    );
    assert!(
        !wrap_enabled,
        "超大 Markdown 整篇换装前应关闭软换行（避免 resync_list 内 O(N) wrap_sync）"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 回归：大文档打开时 ListState 为**固定小窗口**（O(1) 挂载，与全文行数无关）——
/// mount 同步栈内即可断言 item_count 远小于全文行数（★不建 N 条 → 内存 O(1)），
/// 防止退化成 mount 同步 O(N) 建全文（那正是内存 +~300MB / 打开冻帧的元凶）。
#[gpui::test]
async fn open_large_doc_mounts_list_two_phase(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let line = "x".repeat(60);
    let content = (0..12_000)
        .map(|i| format!("{line} {i:010}\n"))
        .collect::<String>();
    use editor::rope_ext::RopeExt as _;
    let rope = ropey::Rope::from(content.as_str());
    let line_count = rope.lines_len();
    assert!(
        line_count > 4_096,
        "测试应远超固定窗口（512），实际 {line_count} 行"
    );

    let ed_ent = cx.update(|_w, cx| app.read(cx).model.borrow().tabs[0].payload.editor.clone());
    // 同步栈内断言两段式：mount 返回时只建了视口小列表（若非两段式，这里
    // item_count 直接等于全文行数）。
    cx.update(|_w, cx| {
        ed_ent.update(cx, |ed, cx| {
            ed.set_rope_with_stats(rope.clone(), 0, Default::default());
            let ic = ed.test_list_state().item_count();
            assert!(
                ic < line_count && ic <= config::limits::EDITOR_LIST_PROVISIONAL_ROWS,
                "mount 同步栈内应为视口小列表：item_count={ic}（全文 {line_count} 行，\
                     两段式应只建 ≤{}）",
                config::limits::EDITOR_LIST_PROVISIONAL_ROWS
            );
            cx.notify(); // 真实打开路径 load_file_text 会 notify；这里等价驱动首帧 render
        });
    });
    // 固定窗口虚拟化：mount 即就绪（无分帧增长），列表恒为小窗口。
    let mut frames = 0;
    loop {
        cx.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        let done = cx.update(|_w, cx| {
            let ed = ed_ent.read(cx);
            !ed.test_list_is_deferred()
                && ed.test_list_window_len() <= config::limits::EDITOR_LIST_PROVISIONAL_ROWS
                && ed.test_metrics().1 > 0.
        });
        if done {
            break;
        }
        frames += 1;
        if frames > 120 {
            panic!("固定窗口挂载超时：{frames} 帧");
        }
    }
    cx.cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(20));
    cx.run_until_parked();
    let _ = cx.cx.refresh();
    cx.run_until_parked();
    let (mo, vh, lh) = cx.update(|_w, cx| {
        let ed = ed_ent.read(cx);
        (
            ed.list_max_offset(),
            ed.list_viewport_height(),
            ed.test_metrics().1,
        )
    });
    let expected = (line_count.saturating_sub(1)) as f32 * lh - vh;
    assert!(
        mo > expected * 0.9,
        "量程应按全文行数健康：max_off={mo:.0}，预期≈{expected:.0}（行 {line_count}/高 {lh:.0}px）"
    );
}

/// 回归：大文档「分块读盘·渐进装配」——打开期间编辑器内容**渐进**出现（读多少
/// 显示多少），首块挂载即可视，全部读完后内容字节级一致。
/// 逐 tick 驱动协作式调度器，断言在某个中间时刻行数落在 (0, 全文行数) 之间——
/// 证明内容不是「整篇读完一次性原子挂载」，而是逐块推送上屏。
#[gpui::test]
async fn progressive_load_shows_partial_content_early(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-progressive-mount-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    // ~3.3MB / 60k 行：远超异步阈值与首块 256KB 下限，且多于有界通道容量（多块）。
    let line = "x".repeat(48);
    let content = (0..60_000)
        .map(|i| format!("{line} {i:07}\n"))
        .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试文件应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });

    let mut saw_partial = false;
    let mut ticks = 0;
    let mut done = false;
    // 逐 tick（每步至多一个任务轮询）：观察进程中的部分内容；无余量任务即停止。
    while ticks < 3000 {
        if !cx.cx.executor().tick() {
            break;
        }
        ticks += 1;
        let (lc, ready_full) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            let ed = tab.payload.editor.read(cx);
            let outf_block = a.model.borrow().status_ok && ed.value() == content;
            (ed.line_count(), outf_block)
        });
        if lc > 0 && lc < 60_000 {
            saw_partial = true;
        }
        if ready_full {
            done = true;
        }
    }
    assert!(done, "渐进装配应收尾：{ticks} ticks 后未完成");
    assert!(
        saw_partial,
        "应观察到「部分内容先行上屏」的中间态（{ticks} ticks；若缺 256KB 首块下限/逐块外推则为整篇原子挂载）"
    );
    let (dlc, final_ok) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        (
            tab.payload.editor.read(cx).display_line_count(),
            tab.payload.editor.read(cx).value() == content,
        )
    });
    assert!(final_ok, "最终内容应与文件字节级一致");
    assert_eq!(dlc, 60_000, "最终显示行数应为全文行数");
    let _ = std::fs::remove_file(&dir);
}

/// P1（消除主线程逐块 `Rope::insert` 冻结）：大文档打开改为「首块即时挂载（内容瞬时
/// 可见）+ 锁输入，后台整篇建 rope，EOF 一次 O(1) 换装」——主线程不再逐块追加。本测试
/// 锁定语义不回归：内容消息只发 1 个首块（chunks=1）、进度消息至少 1 条（状态栏
/// 「数字跳动」，P2）、notify 在 [2, 2+ticks]（节流，WARN-1）、`open_fast_count`/
/// `open_finish_count` 各 1 次、装载期 `loading_lock` 置位（锁输入防编辑竞态）且收尾后
/// 复位、最终内容字节级一致、行数正确。
#[gpui::test]
async fn progressive_open_batches_and_preserves_semantics(cx: &mut TestAppContext) {
    use crate::app::file_ops::{
        PROGRESSIVE_OPEN_CHUNKS, PROGRESSIVE_OPEN_NOTIFIES, PROGRESSIVE_OPEN_TICKS,
    };
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // ~12MB / 6 万行：远超首块下限，且 fake 调度器一轮内可完成后台整篇建 rope。
    let dir = std::env::temp_dir().join(format!(
        "gpui-p1-open-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..60_000)
        .map(|i| format!("{} {i:09}\n", "y".repeat(200)))
        .collect::<String>();
    assert!(
        content.len() > 256 * 1024,
        "测试文件应远超首块下限（实际 {} B）",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();

    PROGRESSIVE_OPEN_NOTIFIES.store(0, Ordering::Relaxed);
    PROGRESSIVE_OPEN_CHUNKS.store(0, Ordering::Relaxed);
    PROGRESSIVE_OPEN_TICKS.store(0, Ordering::Relaxed);
    let mut frames = 0;
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            !a.model.borrow().tabs[i].payload.loading_lock
                && a.model.borrow().tabs[i].payload.editor.read(cx).value() == content
                && a.open_finish_count >= 1
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 1000 {
            panic!("P1 大文档打开超时：{} 帧", frames);
        }
    }
    let (chunks, notifies, ticks, fast, finish) = (
        PROGRESSIVE_OPEN_CHUNKS.load(Ordering::Relaxed),
        PROGRESSIVE_OPEN_NOTIFIES.load(Ordering::Relaxed),
        PROGRESSIVE_OPEN_TICKS.load(Ordering::Relaxed),
        cx.update(|_, cx| app.read(cx).open_fast_count),
        cx.update(|_, cx| app.read(cx).open_finish_count),
    );
    // P1：内容消息只发首块一个；快/慢段各 1 次。
    assert_eq!(chunks, 1, "P1 只应发 1 个首块内容消息（实际 {chunks}）");
    assert_eq!(fast, 1, "两段式快段（首块挂载）应执行 1 次");
    assert_eq!(finish, 1, "两段式慢段（整篇换装）应执行 1 次");
    // P2：至少一条进度消息（状态栏「数字跳动」）；notify = 首块挂载 + 收尾 + 节流后的
    // 进度跳（每 4 条进步触发一次，WARN-1）→ 上界「2 + ticks」、下界「2」。
    assert!(
        ticks >= 1,
        "应收到 ≥1 条进度消息（状态栏数字跳动，实际 {ticks}）"
    );
    assert!(
        notifies >= 2 && notifies <= 2 + ticks,
        "P1+P2 notify 应在 [2, 2+ticks]（节流）内（实际 {notifies}，ticks={ticks}）"
    );
    // 语义保真：最终内容字节级一致（整篇换装）已断言；行数对账。
    let lc = cx.update(|_, cx| {
        app.read(cx)
            .model
            .borrow()
            .tabs
            .last()
            .unwrap()
            .payload
            .editor
            .read(cx)
            .display_line_count()
    });
    assert_eq!(lc, 60_000, "最终行数应为全文行数");
    let _ = std::fs::remove_file(&dir);
}

/// P2（状态栏「数字跳动」回归）：大文档打开期间状态栏行/字数应**随读随跳**——生产者
/// 每块推一次 `OpenMsg::Progress`，消费端 O(1) 更新 `tab.payload.line_count`/`tab.payload.char_count`
/// 并 notify，而不是「挂载小计数 → 整篇换装瞬间跳到终值」。逐 tick 驱动协作式调度器，
/// 断言中间某时刻 `tab.payload.char_count` 严格落在 `(0, 全文字符数)` 之间且单调不减（跳动
/// 而非跳变），收尾后等于全文字符数、内容字节级一致。
#[gpui::test]
async fn progressive_open_ticks_status_counts(cx: &mut TestAppContext) {
    use crate::app::file_ops::{PROGRESSIVE_OPEN_CHUNKS, PROGRESSIVE_OPEN_TICKS};
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // ~12MB / 6 万行：远超首块下限，多块（1MB/块 → ~11 条进度）。
    let dir = std::env::temp_dir().join(format!(
        "gpui-p2-tick-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..60_000)
        .map(|i| format!("{} {i:09}\n", "y".repeat(120)))
        .collect::<String>();
    assert!(
        content.len() > 2 * 1024 * 1024,
        "测试文件应远超首块下限且多块（实际 {} B）",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    let full_chars = content.chars().count();

    PROGRESSIVE_OPEN_CHUNKS.store(0, Ordering::Relaxed);
    PROGRESSIVE_OPEN_TICKS.store(0, Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });

    let mut saw_intermediate = false;
    let mut prev_char = 0usize;
    let mut monotonic = true;
    let mut done = false;
    let mut steps = 0;
    while steps < 3000 {
        if !cx.cx.executor().tick() {
            break;
        }
        steps += 1;
        let (cc, lock) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            (tab.payload.char_count, tab.payload.loading_lock)
        });
        if cc < prev_char {
            monotonic = false; // 计数回退 = 抖动/跳变，数字跳动不得回退
        }
        prev_char = cc;
        if !done && cc > 0 && cc < full_chars {
            saw_intermediate = true; // 中间态：正从某块计数往全文计数跳
        }
        if !lock && cc == full_chars {
            done = true;
        }
    }
    assert!(
        done,
        "P2 大文档打开应收尾（{steps} steps；char_count={prev_char}/{full_chars}）"
    );
    assert!(
        saw_intermediate,
        "应观察到状态栏字符数中间态（数字跳动：首块计数 → 全文计数）；{steps} steps 内未见"
    );
    assert!(monotonic, "状态栏字符数应单调不减（跳动而非跳变/回退）");
    assert_eq!(
        PROGRESSIVE_OPEN_CHUNKS.load(Ordering::Relaxed),
        1,
        "P2 内容消息仍只发首块 1 条（不开逐块上屏）"
    );
    assert!(
        PROGRESSIVE_OPEN_TICKS.load(Ordering::Relaxed) >= 1,
        "P2 应收到 ≥1 条进度消息支撑状态栏跳动"
    );
    let final_ok = cx.update(|_w, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        tab.payload.char_count == full_chars
            && tab.payload.editor.read(cx).value() == content
            && tab.payload.editor.read(cx).display_line_count() == 60_000
    });
    assert!(final_ok, "P2 收尾后全文字符数/内容/行数应对账一致");
    let _ = std::fs::remove_file(&dir);
}

/// 首块挂载由生产端在后台建好 `PreparedText`（Rope / 行数 / 字符数 / 行宽统计 /
/// 文档形状）→ 消费端 O(1) 接管：
/// 1) 首块挂载态 `line_count`/`char_count` 与旧 `str::lines().count().max(1)` /
///    `chars().count()` 同值，悬挂内容为文件前缀（渐进语义不变）；
/// 2) 首块 `DocumentShape` 精确等于 `DocumentShape::from_rope(首块 rope)`；
/// 3) EOF 换装后整篇形状仍精确等于 `from_rope`（1.2MB ≤4MiB 场景：旧路径会在
///    UI 线程 `replace_text_keep_id`/`from_parts` 精确全扫形状；新路径 `SHAPE_EXACT_SCANS`
///    零增量）；
/// 4) 最终计数/内容对账一致、`loading_lock` 已复位。
#[gpui::test]
async fn progressive_first_chunk_mount_uses_producer_prepared_data_and_shape(
    cx: &mut TestAppContext,
) {
    use editor::DocumentShape;
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-first-chunk-shape-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    // ~4.2MB / 700 行，每行 2000 列中文（6005 字节 → Long 行；首块 ~43 行 ≈258KB）。
    // >4MB 使块/进度消息数超过有界通道容量（4），测试可观测到首块挂载中间态。
    let content: String = (0..700)
        .map(|i| format!("{i:04} {}\n", "列".repeat(2000)))
        .collect();
    assert!(content.len() > 4 * 1024 * 1024 && content.len() < 5 * 1024 * 1024);
    std::fs::write(&dir, &content).unwrap();
    let scans_before = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });

    // 首块挂载中间态：值非空、为全文真前缀、loading_lock 置位且在 EOF 之前。
    let mut first_mount: Option<(String, usize, usize, DocumentShape)> = None;
    let mut done = false;
    let mut steps = 0usize;
    while steps < 3000 {
        if !cx.cx.executor().tick() {
            break;
        }
        steps += 1;
        if first_mount.is_none() {
            first_mount = cx.update(|_w, cx| {
                let a = app.read(cx);
                let model = a.model.borrow();
                let i = model.tabs.len().saturating_sub(1);
                let tab = model.tabs.get(i)?;
                let ed = tab.payload.editor.read(cx);
                let val = ed.value();
                if !val.is_empty()
                    && val.len() < content.len()
                    && tab.payload.loading_lock
                    && a.open_finish_count == 0
                {
                    Some((
                        val,
                        ed.display_line_count(),
                        ed.char_count(),
                        ed.document_shape().clone(),
                    ))
                } else {
                    None
                }
            });
        }
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            !tab.payload.loading_lock
                && a.open_finish_count >= 1
                && tab.payload.editor.read(cx).value() == content
        });
        if ready {
            done = true;
            break;
        }
    }
    assert!(done, "渐进打开应在 {steps} ticks 内收尾");
    let (partial, mounted_lines, mounted_chars, mounted_shape) =
        first_mount.expect("应观察到首块挂载中间态（loading_lock + 部分内容）");
    assert!(
        content.starts_with(&partial) && partial.len() < content.len(),
        "首块内容应为全文真前缀（部分内容先行上屏）"
    );
    assert_eq!(
        mounted_lines,
        partial.lines().count().max(1),
        "首块行数应与旧 prep_first_lines_hint 同值"
    );
    assert_eq!(
        mounted_chars,
        partial.chars().count(),
        "首块字符数应与旧 chars().count() 同值"
    );
    let partial_rope = ropey::Rope::from(partial.as_str());
    assert_eq!(
        mounted_shape,
        DocumentShape::from_rope(&partial_rope),
        "首块形状应精确等于 from_rope(首块内容)"
    );
    assert!(
        mounted_shape.has_long_lines(),
        "首块精确形状应识别 Long 行（估算会错判 Normal）"
    );

    let (shape, rope_lines, display_lines, tab_lines, tab_chars, lock) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        let ed = tab.payload.editor.read(cx);
        (
            ed.document_shape().clone(),
            ed.line_count(),
            ed.display_line_count(),
            tab.payload.line_count,
            tab.payload.char_count,
            tab.payload.loading_lock,
        )
    });
    let scans_after = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    assert!(!lock, "收尾后 loading_lock 应复位");
    assert_eq!(display_lines, 700, "最终显示行数应为全文行数");
    assert_eq!(tab_lines, 700, "最终状态栏行数应为全文行数");
    assert_eq!(
        tab_chars,
        content.chars().count(),
        "最终字符数应含换行精确对账"
    );
    assert_eq!(rope_lines, 701, "rope 行数含尾幻影空行");
    let expected = DocumentShape::from_rope(&ropey::Rope::from(content.as_str()));
    assert_eq!(shape, expected, "EOF 换装后整篇形状应精确等于 from_rope");
    assert_eq!(shape.max_line_bytes(), 6005, "最长行字节数（4+1+2000×3）");
    assert_eq!(shape.max_line_chars(), 2005, "最长行字符数（4+1+2000）");
    assert!(shape.has_long_lines(), "整篇应识别 Long 行");
    assert_eq!(
        scans_after.wrapping_sub(scans_before),
        0,
        "首块挂载 + EOF 换装全程不得在 UI 线程做形状精确全扫（SHAPE_EXACT_SCANS 应零增量）"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 1MB 级多列长行文件（≤4MiB）：旧路径首块 `from_parts` 与 EOF `replace_text_keep_id`
/// 都会在 UI 线程精确全扫形状（1MB 测试多列.js 场景）；新路径后台给出形状后
/// `SHAPE_EXACT_SCANS` 零增量，且形状仍精确（Long 行分类不被估算抹成 Normal）。
#[gpui::test]
async fn progressive_eof_swap_exact_shape_without_ui_scan_1mb_long_lines(cx: &mut TestAppContext) {
    use editor::DocumentShape;
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-eof-shape-1mb-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content: String = (0..200)
        .map(|i| format!("{i:04} {}\n", "列".repeat(2000)))
        .collect();
    assert!(content.len() > 1024 * 1024 && content.len() < 4 * 1024 * 1024);
    std::fs::write(&dir, &content).unwrap();
    let scans_before = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut done = false;
    for _ in 0..2000 {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            !tab.payload.loading_lock
                && a.open_finish_count >= 1
                && tab.payload.editor.read(cx).value() == content
        });
        if ready {
            done = true;
            break;
        }
    }
    assert!(done, "1MB 级多列文件渐进打开应完成");
    let (shape, rope_lines, display_lines, tab_lines, tab_chars, lock) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        let ed = tab.payload.editor.read(cx);
        (
            ed.document_shape().clone(),
            ed.line_count(),
            ed.display_line_count(),
            tab.payload.line_count,
            tab.payload.char_count,
            tab.payload.loading_lock,
        )
    });
    let scans_after = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    let expected = DocumentShape::from_rope(&ropey::Rope::from(content.as_str()));
    assert!(!lock);
    assert_eq!(display_lines, 200);
    assert_eq!(tab_lines, 200);
    assert_eq!(rope_lines, 201, "rope 行数含尾幻影空行");
    assert_eq!(tab_chars, content.chars().count());
    assert_eq!(shape, expected, "1MB 多列文件形状应精确等于 from_rope");
    assert_eq!(shape.max_line_bytes(), 6005);
    assert_eq!(shape.max_line_chars(), 2005);
    assert!(shape.has_long_lines());
    assert_ne!(
        shape,
        DocumentShape::estimate_for_parts(shape.line_count(), shape.max_line_chars()),
        "不得退回近似估计"
    );
    assert_eq!(
        scans_after.wrapping_sub(scans_before),
        0,
        "≤4MiB 多列文件亦不得在 UI 线程触发形状精确全扫"
    );
    let _ = std::fs::remove_file(&dir);
}

/// EOF 换装精确形状（长行文件 >4MiB）：旧 `replace_text_keep_id` 超过 4MiB 走近似
/// 估计（max_line_bytes = max_line_chars 错）；新路径后台 `DocumentShape::from_rope`
/// 算出精确形状直接接管（且 `SHAPE_EXACT_SCANS` 零增量）。
#[gpui::test]
async fn progressive_eof_swap_preserves_exact_shape_long_line(cx: &mut TestAppContext) {
    use editor::DocumentShape;
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-eof-shape-long-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    // 单超长行 150 万中文字符 = 4,500,000 字节 > 4MiB + 第二行（尾换行）。
    let long_chars = 1_500_000usize;
    let content = format!("{}\n尾行\n", "长".repeat(long_chars));
    assert!(content.len() > 4 * 1024 * 1024);
    std::fs::write(&dir, &content).unwrap();
    let scans_before = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut done = false;
    for _ in 0..3000 {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            !tab.payload.loading_lock
                && a.open_finish_count >= 1
                && tab.payload.editor.read(cx).value() == content
        });
        if ready {
            done = true;
            break;
        }
    }
    assert!(done, "长行大文件渐进打开应完成");
    let (shape, rope_lines, display_lines, lock) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        let ed = tab.payload.editor.read(cx);
        (
            ed.document_shape().clone(),
            ed.line_count(),
            ed.display_line_count(),
            tab.payload.loading_lock,
        )
    });
    let scans_after = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    let expected = DocumentShape::from_rope(&ropey::Rope::from(content.as_str()));
    assert!(!lock);
    assert_eq!(display_lines, 2, "显示行数 = 超长行 + 尾行");
    assert_eq!(rope_lines, 3, "rope 行数含尾幻影空行");
    assert_eq!(shape, expected, "长行文件 EOF 后形状应精确等于 from_rope");
    assert_eq!(shape.max_line_bytes(), long_chars * 3);
    assert_eq!(shape.max_line_chars(), long_chars);
    assert!(shape.has_extreme_lines(), "超长行应判 Extreme");
    assert_ne!(
        shape,
        DocumentShape::estimate_for_parts(shape.line_count(), shape.max_line_chars()),
        ">4MiB 不得退回近似估计（旧路径会错）"
    );
    assert_eq!(
        scans_after.wrapping_sub(scans_before),
        0,
        "长行文件挂载 + EOF 换装不得触发 UI 形状精确全扫"
    );
    let _ = std::fs::remove_file(&dir);
}

/// EOF 换装精确形状（多行文件 >4MiB）：行数/逐行字节分布/长行分类均来自后台精确
/// 形状；`SHAPE_EXACT_SCANS` 零增量。
#[gpui::test]
async fn progressive_eof_swap_preserves_exact_shape_many_lines(cx: &mut TestAppContext) {
    use editor::DocumentShape;
    use std::sync::atomic::Ordering;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-eof-shape-lines-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut content = String::new();
    for i in 0..25_000 {
        content.push_str(&format!("{i:05} {}\n", "x".repeat(180)));
    }
    // 加一条 5000 字中文行（15000 字节 → Long，且 max_line_bytes ≠ max_line_chars）。
    content.push_str(&format!("{}\n", "中".repeat(5000)));
    assert!(content.len() > 4 * 1024 * 1024);
    std::fs::write(&dir, &content).unwrap();
    let scans_before = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut done = false;
    for _ in 0..3000 {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let tab = &a.model.borrow().tabs[i];
            !tab.payload.loading_lock
                && a.open_finish_count >= 1
                && tab.payload.editor.read(cx).value() == content
        });
        if ready {
            done = true;
            break;
        }
    }
    assert!(done, "多行大文件渐进打开应完成");
    let (shape, rope_lines, display_lines, tab_lines, tab_chars, lock) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let tab = &a.model.borrow().tabs[i];
        let ed = tab.payload.editor.read(cx);
        (
            ed.document_shape().clone(),
            ed.line_count(),
            ed.display_line_count(),
            tab.payload.line_count,
            tab.payload.char_count,
            tab.payload.loading_lock,
        )
    });
    let scans_after = editor::buffer::SHAPE_EXACT_SCANS.load(Ordering::Relaxed);
    let expected = DocumentShape::from_rope(&ropey::Rope::from(content.as_str()));
    assert!(!lock);
    assert_eq!(display_lines, 25_001, "显示行数 = 25000 普通行 + 1 中文行");
    assert_eq!(tab_lines, 25_001);
    assert_eq!(rope_lines, 25_002, "rope 行数含尾幻影空行");
    assert_eq!(tab_chars, content.chars().count());
    assert_eq!(shape, expected, "多行文件 EOF 后形状应精确等于 from_rope");
    assert_eq!(shape.max_line_bytes(), 15_000);
    assert_eq!(shape.max_line_chars(), 5_000);
    assert!(shape.has_long_lines(), "中文长行应判 Long");
    assert_ne!(
        shape,
        DocumentShape::estimate_for_parts(shape.line_count(), shape.max_line_chars()),
        ">4MiB 不得退回近似估计（旧路径会错）"
    );
    assert_eq!(
        scans_after.wrapping_sub(scans_before),
        0,
        "多行文件挂载 + EOF 换装不得触发 UI 形状精确全扫"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 回归：大文档分块读盘**中途出错**（首块已挂载、EOF 前读盘报错，如
/// 后续读到非法 UTF-8 → 只发 `Err` 不发 `Eof`）时，`report_open_failure` 必须**解锁**
/// `loading_lock`——否则选项卡永久停在「已显示首块但不可编辑/滚动」的锁状态
/// （此前 `loading_lock` 只在 `finish_file_text` 复位，失败路径漏解锁）。
/// 失败语义 = 保留已读到的部分内容、可继续查看/编辑。
#[gpui::test]
async fn mid_read_failure_unlocks_loading_lock(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // 前 512KB 合法（>首块 256KB 下限 → 首块先送出并挂载），随后一个 0xFF 非法
    // UTF-8 字节 → 后台 ChunkReader 在首块之后报 InvalidData（只发 Err、不发 Eof）；
    // 读缓冲 256KB，第三个 advance 恰从 0xFF 处开始即报错。
    let dir = std::env::temp_dir().join(format!(
        "gpui-midread-fail-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut good = String::new();
    while good.len() < 512 * 1024 {
        good.push_str("行内容 0123456789 abcdefghij\n");
    }
    let mut bytes = good.into_bytes();
    bytes.push(0xFF);
    bytes.extend_from_slice("\n余下内容\n".as_bytes());
    std::fs::write(&dir, &bytes).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });

    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let (lock, failed, mounted) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
            (
                a.model.borrow().tabs[i].payload.loading_lock,
                !a.model.borrow().status_ok,
                ed.value().len() > 0,
            )
        });
        if failed && mounted && !lock {
            break; // 失败已报、首块已挂载、且锁被解开（BLOCK-1 修复生效）
        }
        frames += 1;
        if frames > 1000 {
            panic!("中途读盘失败未解锁 loading_lock（frames={frames}）");
        }
    }
    // 已读首块内容保留、可继续查看（编辑区有内容）。
    let content_len = cx.update(|_w, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i]
            .payload
            .editor
            .read(cx)
            .value()
            .len()
    });
    assert!(content_len > 0, "首块内容应保留：{content_len} 字节");
    let _ = std::fs::remove_file(&dir);
}

/// A4（承接原“预览与编辑器共享源 Rope”回归）：大 md 打开（完整异步流水线 +
/// `finish_file_text` 装预览）后，右栏统一组件 WyEditor 由**同一棵编辑器 Rope**（ropey
/// 2.0 Arc 树，`Clone` O(1)）后台 `open_from_rope` 装配——不物化第二份源文本，
/// MD 现在只有这一份预览解析态（不再有 MarkdownPreview 的第二份扫描）。
#[gpui::test]
async fn large_md_preview_covers_full_source(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-md-share-rope-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    // 块数足够多（转成 >128KB 文本）→ 走异步流水线（finish 安装 md_wy）。
    let n = 4_800;
    let content = (0..n)
            .map(|i| {
                format!("# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n")
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let loaded = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            // Step2：提前整篇解析可能先于编辑区收尾装好预览 → 就绪必须等**编辑区也
            // 全文落定**（预览全文 = 编辑区全文的唯一判据在两者都完成之后成立）。
            t.payload.editor.read(cx).value() == content
                && t.payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if loaded {
            break;
        }
        frames += 1;
        if frames > 300 {
            panic!("大 md 打开/预览装配超时：{frames} 帧");
        }
    }
    // 预览全文 = 编辑区正文（md_wy 从同一棵 Rope 装配，覆盖完整源；一份解析态）。
    let (wy_text, ed_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        (
            a.model.borrow().tabs[i]
                .payload
                .md_wy
                .as_ref()
                .unwrap()
                .read(cx)
                .text()
                .to_string(),
            a.model.borrow().tabs[i]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string(),
        )
    });
    assert_eq!(
        wy_text, ed_text,
        "大 md WyEditor 预览应覆盖完整源（与编辑区一致）"
    );
    let _ = std::fs::remove_file(&dir);
}

/// Step2：大文档 md 冷开「提前开跑 + EOF 收尾**不双 install、不竞态**」。真实异步
/// 流水线全流程断言：右栏预览由「打开即提前整篇解析」装好（`md_wy_early == Done`——
/// EOF 收尾让位不重复 install），`open_finish_count == 1`，且预览全文 == 编辑区全文
/// == 源文件。
#[gpui::test]
async fn large_md_open_early_install_skips_eof_double(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-early-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..4800)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            t.payload.editor.read(cx).value() == content
                && a.open_finish_count >= 1
                && t.payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).is_loaded())
                    .unwrap_or(false)
                && t.live2
                    .as_ref()
                    .map(|l| l.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 300 {
            panic!("大 md 打开/预览装配超时：{frames} 帧");
        }
    }
    let (
        early,
        finish,
        wy_text,
        ed_text,
        live_edit,
        live_loaded,
        live_editable,
        live_text,
        pending,
    ) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        let live = t.live2.as_ref().expect("大 md 打开应已创建 live2 空壳");
        (
            t.payload.md_wy_install.early,
            a.open_finish_count,
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
            t.payload.editor.read(cx).value().to_string(),
            t.live_edit,
            live.read(cx).is_loaded(),
            live.read(cx).is_editable(),
            live.read(cx).text().to_string(),
            t.live_open_pending.is_some(),
        )
    });
    assert_eq!(
        early,
        Some(crate::app::MdWyEarly::Done),
        "整篇解析应由「提前开跑」路径装好（EOF 收尾让位不重复 install）"
    );
    assert_eq!(finish, 1, "EOF 收尾应仍执行 1 次（统计/状态用，预览让位）");
    assert_eq!(ed_text, content, "编辑区应全文落定");
    assert_eq!(wy_text, ed_text, "预览全文应 == 编辑区全文");
    assert!(live_edit, "大 md 打开默认应停留在 WYSIWYG");
    assert!(live_loaded, "EOF 收尾后 live2 应已安装全文");
    assert!(live_editable, "pending 结束后 live2 应可编辑");
    assert_eq!(live_text, content, "live2 应复用全文解析结果并覆盖完整源");
    assert!(!pending, "最终安装完成应清 pending");
    let _ = std::fs::remove_file(&dir);
}

/// 大 Markdown 异步打开首帧即默认进入全宽 WYSIWYG 宿主（`app-live-body` /
/// `live-body`），加载途中逐帧都不得渲染源码分屏（`app-split-body`）或分割线
/// （`splitter`）；EOF 收尾装好 live2 后全文即见且可编辑。
#[gpui::test]
async fn large_md_first_frame_is_live_not_split(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-first-frame-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let n = 4_800;
    let content = (0..n)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    // 打开动作同步建立 pending live2 空壳后，不推进后台任务，立即画首帧。
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (first_live_edit, first_live_some, first_loaded, first_editable, first_pending) = cx
        .update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            (
                t.live_edit,
                t.live2.is_some(),
                t.live2
                    .as_ref()
                    .map(|l| l.read(cx).is_loaded())
                    .unwrap_or(false),
                t.live2
                    .as_ref()
                    .map(|l| l.read(cx).is_editable())
                    .unwrap_or(true),
                t.live_open_pending.is_some(),
            )
        });
    assert!(first_live_edit, "大 md 打开首帧应处于 live_edit");
    assert!(first_live_some, "大 md 打开应同步建立 live2 空壳");
    assert!(!first_loaded, "首帧 live2 应尚未安装全文");
    assert!(!first_editable, "pending 期间 live2 应模型级只读");
    assert!(first_pending, "首帧应处于 pending 打开态");
    assert!(
        cx.debug_bounds("app-live-body").is_some(),
        "首帧应渲染全宽 WYSIWYG 宿主容器 app-live-body"
    );
    assert!(
        cx.debug_bounds("editor-area").is_some(),
        "首帧应渲染全宽编辑区容器"
    );
    assert!(
        cx.debug_bounds("app-split-body").is_none(),
        "首帧不得渲染默认源码 + 预览分屏"
    );
    assert!(
        cx.debug_bounds("splitter").is_none(),
        "首帧不得渲染分屏分割线"
    );
    assert!(
        cx.debug_bounds("preview-md-wy").is_none(),
        "首帧不得渲染右侧 md_wy 预览栏"
    );
    let first_label = cx.debug_bounds("live-open-pending-label").is_some();
    let first_live_body = cx.debug_bounds("live-body").is_some();
    assert!(
        first_label || first_live_body,
        "首帧应显示全宽加载占位或已就绪 live 正文（label={first_label}, live_body={first_live_body}）"
    );

    // 逐 tick + 逐帧 draw：加载途中每一帧都保持全宽 WYSIWYG 宿主、不闪分屏。
    let mut frames = 0usize;
    let mut done = false;
    let mut saw_pending_frames = 0usize;
    while frames < 3000 {
        let ticked = cx.cx.executor().tick();
        if !ticked {
            break;
        }
        frames += 1;
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            cx.debug_bounds("app-live-body").is_some(),
            "第 {frames} 帧丢失全宽 WYSIWYG 宿主 app-live-body"
        );
        assert!(
            cx.debug_bounds("app-split-body").is_none(),
            "第 {frames} 帧闪出源码分屏 app-split-body"
        );
        assert!(
            cx.debug_bounds("splitter").is_none(),
            "第 {frames} 帧闪出分屏分割线 splitter"
        );
        assert!(
            cx.debug_bounds("preview-md-wy").is_none(),
            "第 {frames} 帧闪出右侧 md_wy 预览栏"
        );
        let (pending_now, live_loaded_now, ready_now) = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            let live = t.live2.as_ref();
            let live_loaded = live.map(|l| l.read(cx).is_loaded()).unwrap_or(false);
            let live_text = live
                .map(|l| l.read(cx).text().to_string())
                .unwrap_or_default();
            let ed_text = t.payload.editor.read(cx).value().to_string();
            let md_loaded = t
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false);
            let ready = t.live_edit
                && live_loaded
                && live_text == content
                && ed_text == content
                && md_loaded
                && t.live_open_pending.is_none();
            (t.live_open_pending.is_some(), live_loaded, ready)
        });
        if pending_now {
            saw_pending_frames += 1;
        }
        done = ready_now;
        assert!(
            done || pending_now || !live_loaded_now,
            "第 {frames} 帧应仍在 pending 或已完成安装"
        );
        if done {
            break;
        }
    }
    assert!(
        done,
        "大 md 应在 3000 ticks 内完成默认 live2 安装（frames={frames}, pending_frames={saw_pending_frames}）"
    );
    assert!(
        saw_pending_frames > 0,
        "逐 tick 应观察到至少一帧 pending 打开态"
    );
    let (live_edit, live_loaded, live_editable, live_text, pending, ed_text, md_text) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            let live = t.live2.as_ref().expect("live2 应存在");
            (
                t.live_edit,
                live.read(cx).is_loaded(),
                live.read(cx).is_editable(),
                live.read(cx).text().to_string(),
                t.live_open_pending.is_some(),
                t.payload.editor.read(cx).value().to_string(),
                t.payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).text().to_string())
                    .unwrap_or_default(),
            )
        });
    assert!(live_edit, "最终应保持 live_edit");
    assert!(live_loaded, "最终 live2 应已加载");
    assert!(live_editable, "最终 live2 应可编辑");
    assert_eq!(live_text, content, "live2 应覆盖完整源");
    assert!(!pending, "最终应清掉 pending");
    assert_eq!(ed_text, content, "源码编辑区应全文落定");
    assert_eq!(md_text, content, "md_wy 应覆盖完整源");
    let _ = std::fs::remove_file(&dir);
}

/// pending 打开期间 live2 空壳必须模型级只读：直接 `replace_range` 与真实
/// `Paste` 都不得改动 live2 / 源码 / md_wy；装好后才恢复可编辑并全文落定。
#[gpui::test]
async fn large_md_pending_live_rejects_edit_and_paste(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-pending-ro-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..4800)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut partial_seen = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial_seen = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            !t.payload.editor.read(cx).value().is_empty()
                && t.live_open_pending.is_some()
                && t.live2
                    .as_ref()
                    .map(|l| !l.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if partial_seen {
            break;
        }
    }
    assert!(
        partial_seen,
        "应能在 pending 且首块已挂载的中间态编辑拒绝测试"
    );
    let (live, editable_before, live_before, ed_before, md_before) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        let live = t.live2.clone().expect("pending live2 空壳应存在");
        (
            live.clone(),
            live.read(cx).is_editable(),
            live.read(cx).text().to_string(),
            t.payload.editor.read(cx).value().to_string(),
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
        )
    });
    assert!(!editable_before, "pending live2 应不可编辑");
    assert!(live_before.is_empty(), "pending live2 尚未安装内容");
    // 直接编辑 API 必须被模型级只读门拒绝（输入/IME/粘贴共用该门）。
    cx.update(|_, cx| {
        live.update(cx, |ed, cx| {
            ed.replace_range(0..0, "PENDING_DIRECT_EDIT", cx)
        });
    });
    let (live_after_direct, ed_after_direct, md_after_direct, pending_after_direct) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            (
                t.live2
                    .as_ref()
                    .map(|l| l.read(cx).text().to_string())
                    .unwrap_or_default(),
                t.payload.editor.read(cx).value().to_string(),
                t.payload
                    .md_wy
                    .as_ref()
                    .map(|w| w.read(cx).text().to_string())
                    .unwrap_or_default(),
                t.live_open_pending.is_some(),
            )
        });
    assert_eq!(
        live_after_direct, live_before,
        "pending 期间 live2 不得被直接编辑改动"
    );
    assert_eq!(
        ed_after_direct, ed_before,
        "pending 期间源码编辑区不得被改动"
    );
    assert_eq!(
        md_after_direct, md_before,
        "pending 期间 md_wy 只读预览不得被改动"
    );
    assert!(pending_after_direct, "直接编辑拒绝后仍应处于 pending");
    // 真实焦点 + Paste 动作（原始 Window 派发，不经会排空后台任务的测试便捷入口，
    // 以保持在 pending 中间态）：同样不得改动任何正文。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("PENDING_PASTE".to_string()));
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
        window.dispatch_action(Box::new(crate::actions::Paste), cx);
    });
    let (live_after, ed_after, md_after, pending_after) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        (
            t.live2
                .as_ref()
                .map(|l| l.read(cx).text().to_string())
                .unwrap_or_default(),
            t.payload.editor.read(cx).value().to_string(),
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
            t.live_open_pending.is_some(),
        )
    });
    assert_eq!(live_after, live_before, "pending 期间 Paste 不得改动 live2");
    assert_eq!(ed_after, ed_before, "pending 期间 Paste 不得改动源码编辑区");
    assert_eq!(
        md_after, md_before,
        "pending 期间 Paste 不得改动 md_wy 预览"
    );
    assert!(pending_after, "Paste 拒绝后仍应处于 pending");
    // 完成安装：全文落定、恢复可编辑、无探针文本泄漏。
    let mut done = false;
    for _ in 0..400 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            t.live2
                .as_ref()
                .map(|l| l.read(cx).is_loaded())
                .unwrap_or(false)
                && !t.live_open_pending.is_some()
        });
        if done {
            break;
        }
    }
    assert!(done, "pending 安装应在 400 帧内完成");
    let (live_editable, live_text, ed_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        let live = t.live2.as_ref().expect("live2 应存在");
        (
            live.read(cx).is_editable(),
            live.read(cx).text().to_string(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert!(live_editable, "安装完成后 live2 应恢复可编辑");
    assert_eq!(live_text, content, "live2 应全文落定且不含 pending 期输入");
    assert_eq!(ed_text, content, "源码编辑区应全文落定");
    let _ = std::fs::remove_file(&dir);
}

/// pending 打开期间用户切 OFF（源码态）：取消 pending/live2 空壳且 EOF 收尾后
/// 不得自动重进；正文正常落定，之后手动再切 ON 仍可安装全文。
#[gpui::test]
async fn large_md_pending_toggle_off_no_auto_reentry(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-pending-toggle-off-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let content = (0..4800)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let (pending_before, live_edit_before, live_some_before) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.live2.is_some(),
        )
    });
    assert!(pending_before && live_edit_before && live_some_before);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let (pending_after_off, live_edit_off, live_some_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.live2.is_some(),
        )
    });
    assert!(!pending_after_off, "toggle OFF 应立即清 pending");
    assert!(!live_edit_off, "toggle OFF 应立即退出 live_edit");
    assert!(!live_some_off, "toggle OFF 应丢弃未加载 live2 空壳");
    let mut opened = false;
    for _ in 0..400 {
        cx.run_until_parked();
        opened = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            t.payload.editor.read(cx).value() == content && a.open_finish_count >= 1
        });
        if opened {
            break;
        }
    }
    assert!(opened, "toggle OFF 后大 md 打开仍应在 400 帧内完成");
    let (live_edit_end, live_some_end, pending_end, md_loaded) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        (
            t.live_edit,
            t.live2.is_some(),
            t.live_open_pending.is_some(),
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false),
        )
    });
    assert!(!live_edit_end, "EOF 收尾不得自动重进 WYSIWYG");
    assert!(!live_some_end, "EOF 收尾不得重建 live2");
    assert!(!pending_end, "EOF 收尾后不得残留 pending");
    // 等预览/解析就绪后，手动再 ON 应走正常安装路径得到全文 live2。
    for _ in 0..200 {
        cx.run_until_parked();
        if cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            a.model.borrow().tabs[i]
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false)
        }) {
            break;
        }
    }
    let md_loaded = md_loaded
        || cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            a.model.borrow().tabs[i]
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false)
        });
    assert!(md_loaded, "toggle OFF 后 md_wy 预览仍应正常装好");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let mut live_loaded_again = false;
    for _ in 0..300 {
        cx.run_until_parked();
        live_loaded_again = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            t.live_edit
                && t.live2
                    .as_ref()
                    .map(|l| l.read(cx).is_loaded())
                    .unwrap_or(false)
        });
        if live_loaded_again {
            break;
        }
    }
    assert!(live_loaded_again, "手动再切 ON 后 live2 应在 300 帧内装好");
    let (live_text, ed_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        (
            t.live2
                .as_ref()
                .map(|l| l.read(cx).text().to_string())
                .unwrap_or_default(),
            t.payload.editor.read(cx).value().to_string(),
        )
    });
    assert_eq!(live_text, content, "手动再 ON 后 live2 应覆盖完整源");
    assert_eq!(ed_text, content, "源码编辑区应仍为完整源");
    let _ = std::fs::remove_file(&dir);
}

/// Step2/P1-3：大文档冷开中加载锁拦截编辑，及解锁后编辑对在途提前整篇的 stale
/// 守卫。真实路径：打开 pending 全宽 WYSIWYG；首块挂载后切 OFF 取消 pending 回源码
/// 态（loading_lock 保留），此时真实 Paste 必须被 CodeEditor readonly 拒绝；泵到 EOF
/// 解锁后再真实 `Paste`（`EditorEvent::Edited` → `edit_version`+1）。若提前整篇仍
/// 在途则被编辑拦截（`md_wy_early == None`、不得装旧）；若已装（`Done`）则其后编辑
/// 全走增量，预览恒 == 编辑区；两种时序 `open_finish_count` 都是 1、无崩溃。
#[gpui::test]
async fn large_md_open_edit_during_parse_no_stale_install(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-large-md-edit-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    // > 首块 256KB + 4×1MB 通道容量：首块挂载后仍稳定停留在加载窗口。
    let content = (0..50_000)
            .map(|i| {
                format!(
                    "# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect::<String>();
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&dir, &content).unwrap();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    // 逐帧泵到首块挂载（编辑器有内容且仍在加载窗口）即停，不经 run_until_parked 排空 EOF。
    let mut first = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        first = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            let t = &a.model.borrow().tabs[i];
            t.payload.loading_lock && t.payload.editor.read(cx).value().len() > 0
        });
        if first {
            break;
        }
    }
    assert!(first, "首块应在 600 帧内挂载且仍处加载锁窗口");
    // 打开即默认进入 pending 全宽 WYSIWYG（`spawn_progressive_open` 同步建空壳）：
    // 切 OFF 进入源码态——本用例聚焦**源码编辑区**粘贴（`editor_focus_handle` 在
    // live/pending 态指向 live2，会遇到编辑进 WYSIWYG 而源码不变）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    // 加载锁期：聚焦编辑区 + 真实 Paste 必须被 CodeEditor readonly 拦截。
    let (prefix_before_paste, version_before_paste, readonly_loading, lock_loading) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.editor.read(cx).value().to_string(),
                t.payload.edit_version,
                t.payload.editor.read(cx).is_readonly(),
                t.payload.loading_lock,
            )
        });
    assert!(
        lock_loading && readonly_loading,
        "首块后仍应处于 readonly 加载锁窗口"
    );
    assert!(!prefix_before_paste.is_empty(), "应已挂载首块 prefix");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("早编插入".to_string()));
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
        window.dispatch_action(Box::new(crate::actions::Paste), cx);
    });
    let (after_loading_paste, version_after_loading_paste, still_loading_after_paste) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.editor.read(cx).value().to_string(),
                t.payload.edit_version,
                t.payload.loading_lock,
            )
        });
    assert!(
        still_loading_after_paste,
        "拒绝编辑断言应仍在 EOF 前加载窗口"
    );
    assert_eq!(
        after_loading_paste, prefix_before_paste,
        "加载锁期真实 Paste 不得写入 prefix/不得改源码"
    );
    assert_eq!(
        version_after_loading_paste, version_before_paste,
        "加载锁期被拒 Paste 不得推进 edit_version"
    );
    // 泵到 EOF 解锁（源码全文落定 + readonly 解除；early 可能仍 Pending 或已 Done）。
    let mut eof_done = false;
    for _ in 0..300 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
        eof_done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            a.open_finish_count >= 1
                && m.tabs.get(idx).is_some_and(|t| {
                    let ed = t.payload.editor.read(cx);
                    !t.payload.loading_lock && !ed.is_readonly() && ed.value() == content
                })
        });
        if eof_done {
            break;
        }
    }
    assert!(
        eof_done,
        "加载期 Paste 被拒后 EOF 应在 300 帧内完成全文换装/解锁"
    );
    // 解锁后再真实编辑：若 early 仍 Pending → 编辑应拦截其装旧；若 Done → 增量。
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("早编插入".to_string()));
    cx.dispatch_action(Paste);
    let extra = "早编插入".len();
    let mut done = false;
    for _ in 0..400 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                let ed = t.payload.editor.read(cx).value();
                let early = t.payload.md_wy_install.early;
                ed.len() >= content.len() + extra
                    && (matches!(early, Some(crate::app::MdWyEarly::Done)) || early.is_none())
            })
        });
        if done {
            break;
        }
    }
    assert!(done, "解锁后编辑与 early 收敛应在 400 帧内完成");
    let (early, finish, wy_text, ed_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = idx;
        (
            a.model.borrow().tabs[i].payload.md_wy_install.early,
            a.open_finish_count,
            a.model.borrow().tabs[i]
                .payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).text().to_string())
                .unwrap_or_default(),
            a.model.borrow().tabs[i]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string(),
        )
    });
    assert_eq!(finish, 1, "EOF 收尾应仍执行 1 次");
    assert!(ed_text.contains("早编插入"), "编辑区应含提前编辑内容");
    if matches!(early, Some(crate::app::MdWyEarly::Done)) {
        // 提前整篇已装 → 后续编辑全走增量，预览应恒等于编辑区（含全文 + 编辑）。
        assert_eq!(
            wy_text, ed_text,
            "提前已装 + 编辑走增量：预览应恒等于编辑区（装旧/回滚即失败）"
        );
    } else {
        // 提前整篇被编辑拦截丢弃：不得拖延为 Done/Failed、不得装旧覆盖。
        assert!(
            matches!(early, None),
            "编辑应拦截在途提前整篇（md_wy_early 应复位为 None，实际 {early:?}）"
        );
    }
    let _ = std::fs::remove_file(&dir);
}

/// 回归：固定窗口虚拟化下的大文档「深跳」——Ctrl+End /
/// 搜索跳到远超视口的行时：
/// 1. ListState 恒是**固定小窗口**（O(WINDOW) 挂载，不建 3.2M 条 → 内存 O(1)）；
/// 2. 跳转**瞬时落位**（重定位 `window_base` 到目标行附近并渲染：无占位符、无
///    「分帧增长逐块收敛」循环），比旧「深跳占位 + 逐帧增长」更快且更简单。
#[gpui::test]
async fn deep_jump_lands_instantly_with_window(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let line = "x".repeat(60);
    let content = (0..90_000)
        .map(|i| format!("{line} {i:010}\n"))
        .collect::<String>();
    use editor::rope_ext::RopeExt as _;
    let rope = ropey::Rope::from(content.as_str());
    let line_count = rope.lines_len();

    let ed_ent = cx.update(|_w, cx| app.read(cx).model.borrow().tabs[0].payload.editor.clone());
    cx.update(|_w, cx| {
        ed_ent.update(cx, |ed, cx| {
            ed.set_rope_with_stats(rope.clone(), 0, Default::default());
            cx.notify(); // 等价 load_file_text 的 notify，驱动首帧 render
        });
    });
    // 挂载即就绪：固定小窗口，无分帧增长。
    for _ in 0..5 {
        cx.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.cx.refresh();
    }
    let (deferred, win, base0, rows) = cx.update(|_w, cx| {
        let ed = ed_ent.read(cx);
        (
            ed.test_list_is_deferred(),
            ed.test_list_window_len(),
            ed.test_window_base(),
            ed.line_count(),
        )
    });
    assert!(!deferred, "固定窗口挂载即就绪（无两段式中间态）");
    assert!(
        win <= config::limits::EDITOR_LIST_PROVISIONAL_ROWS,
        "固定窗口应为小窗口，实际 {win}"
    );
    assert_eq!(base0, 0, "未滚动前窗口基址应为 0");
    assert!(rows >= line_count, "行数应加载完整：{rows} ≥ {line_count}");

    // 深跳：选区到全文末尾 → 瞬时落位。
    cx.update(|_w, cx| {
        ed_ent.update(cx, |ed, cx| {
            ed.set_selection_range(content.len().saturating_sub(1)..content.len(), cx);
        });
    });
    for _ in 0..5 {
        cx.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        let _ = cx.cx.refresh();
    }
    let (top, base) = cx.update(|_w, cx| {
        let ed = ed_ent.read(cx);
        (ed.test_text_scroll_top().0, ed.test_window_base())
    });
    assert!(
        top >= line_count.saturating_sub(64),
        "深跳应瞬时滚到全文末尾附近：top={top}（全文 {line_count} 行）"
    );
    assert!(base > 0, "窗口基址应重定位到大行号：base={base}");
    assert!(
        top.saturating_sub(base) < config::limits::EDITOR_LIST_PROVISIONAL_ROWS,
        "目标行应在窗口内：abs_top={top} base={base}"
    );
}

/// 回归（2026-09-16）：底部预留必须被渲染成**可见**的空白区，最后一行不得被
/// 底部横向滚动条盖住。曾用「滚动量程里加 pad」实现，但 gpui 的 List 在下方内容
/// 不足一屏时会**自动上移填满视口**，把预留区吃掉、最后一行贴到视口底（被滚动条
/// 遮住）。修复：把预留做成 ListState 末尾的**真实空白条目**（占行高）。本测试在
/// 真实 app 布局下滚到量程最大值，断言最后一行底边距视口底 ≈ pad（空白真实可见）。
#[gpui::test]
async fn bottom_pad_renders_visible_blank_at_max_scroll(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!("gpui-botpad-{}.txt", std::process::id()));
    let content = (0..300)
        .map(|i| format!("这是第 {i} 行内容"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let ed_ent = {
        let mut notices = 0;
        loop {
            cx.cx
                .executor()
                .advance_clock(std::time::Duration::from_millis(20));
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            let ready = cx.update(|_, cx| {
                let a = app.read(cx);
                let i = a.model.borrow().tabs.len().saturating_sub(1);
                let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
                ed.line_count() > 1 && !ed.test_list_is_deferred()
            });
            if ready {
                break;
            }
            notices += 1;
            if notices > 120 {
                panic!("打开/增长未完成");
            }
        }
        cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            a.model.borrow().tabs[i].payload.editor.clone()
        })
    };
    let (lh, pad, row_count, item_count, want_items) = cx.update(|_, cx| {
        let ed = ed_ent.read(cx);
        (
            ed.test_metrics().1.max(1.),
            ed.test_bottom_pad_px(),
            ed.line_count(),
            ed.test_list_state().item_count(),
            ed.test_scroll_item_count(),
        )
    });
    // 固定窗口虚拟化：条目数恒为小窗口（与全文行数无关），量程按全文
    // `scroll_item_count` 计算——底部预留随量程存在于滚动最底端。
    assert!(
        item_count <= config::limits::EDITOR_LIST_PROVISIONAL_ROWS,
        "固定窗口应是小窗口：item_count={item_count} ≤ {}",
        config::limits::EDITOR_LIST_PROVISIONAL_ROWS
    );
    assert!(
        want_items >= row_count && want_items <= row_count + 16,
        "全文量程条目数应为行数+预留空行：want={want_items} rows={row_count}"
    );
    cx.update(|_, cx| {
        ed_ent.update(cx, |ed, _| ed.test_scroll_to_bottom());
    });
    for _ in 0..4 {
        cx.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(16));
        cx.run_until_parked();
        let _ = cx.cx.refresh();
    }
    cx.run_until_parked();
    let _ = cx.cx.refresh();
    let (ix, off, view2) = cx.update(|_, cx| {
        let ed = ed_ent.read(cx);
        let t = ed.test_text_scroll_top();
        (t.0, t.1, ed.list_viewport_height())
    });
    // 最后一行底边在视口内的 y =（最后一行距滚动顶的行数 × 行高）+ 行高 − 已滚进
    // 顶行的偏移；底部空白 = 视口高 − 该 y。基底预留应 ≈ pad 且 ≥ pad − 1 行。
    let last_top_px = (row_count as f32 - ix as f32) * lh - off;
    let last_bottom = last_top_px + lh;
    let blank_valid = view2 - last_bottom;
    // gpui 对「填充不满一屏」会回退一行把视口填满（浮点舍入所致），实际空白可能
    // 比 pad 少约 1 行；断言「可见空白 ≥ pad − 行高 − 余量」即可证明预留区真实渲染、
    // 最后一行未被横向滚动条盖住。
    assert!(
        blank_valid >= pad - lh - 2.,
        "滚到底后最后一行下方应有可见预留空白：blank={blank_valid:.1}px，pad={pad:.1}px，行高 {lh:.1}（scroll_top=({ix},{off}), view={view2}, rows={row_count}）——真实预留空行未渲染"
    );
    assert!(
        blank_valid <= pad + lh + 1.,
        "底部空白不应明显超过预留：blank={blank_valid:.1}px ≤ pad+行高={:.1}",
        pad + lh + 1.
    );
    let _ = std::fs::remove_file(&dir);
}

/// 临时基准（ignored，release）：开不同体积的真实大文档，量化各阶段耗时——
/// 同步返回 / 内容可见（快段）/ 全文 ListState 分帧增长完成 / 滚动条就绪。
/// 运行：`cargo test --release -- --ignored bench_open_large_multiple --nocapture`
/// 打开期间设 MD_OPEN_DEBUG=1，配合每阶段的墙钟标记定位瓶颈占比。
#[gpui::test]
#[ignore]
async fn bench_open_large_multiple(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    unsafe { std::env::set_var("MD_OPEN_DEBUG", "1") };
    for path in [
        r"../../fixtures/大文档测试.md",
        r"../../fixtures/大文档测试23MB.md",
        r"../../fixtures/大文档测试23MB.txt",
        r"../../fixtures/大文档测试116MB.txt",
    ] {
        println!("========== {path} ==========");
        let t0 = std::time::Instant::now();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(path, window, cx));
        });
        let sync_ms = t0.elapsed().as_millis();
        println!("【open_file 同步返回】 {sync_ms} ms");
        let mut content_ms = None;
        let mut full_ms = None;
        let mut frames = 0;
        loop {
            frames += 1;
            // 推模拟时钟触发分帧增长定时器（真实应用由 OS 定时器/帧循环驱动）。
            cx.cx
                .executor()
                .advance_clock(std::time::Duration::from_millis(20));
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            let (line_count, _item_count, deferred) = cx.update(|_, cx| {
                let a = app.read(cx);
                let i = a.model.borrow().tabs.len().saturating_sub(1);
                let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
                (
                    ed.line_count(),
                    ed.test_list_state().item_count(),
                    ed.test_list_is_deferred(),
                )
            });
            if content_ms.is_none() && line_count > 0 {
                content_ms = Some(t0.elapsed().as_millis() as usize);
            }
            if !deferred && full_ms.is_none() {
                full_ms = Some(t0.elapsed().as_millis() as usize);
            }
            if content_ms.is_some() && full_ms.is_some() {
                break;
            }
            if frames > 4000 {
                println!("【超时】 content={content_ms:?} full={full_ms:?}");
                break;
            }
        }
        println!(
            "【内容可见】 {:?} ms，【ListState 就绪（固定窗口）】 {:?} ms，固定窗口条目 {}（常数），行数 {}",
            content_ms,
            full_ms,
            config::limits::EDITOR_LIST_PROVISIONAL_ROWS,
            cx.update(|_, cx| {
                let a = app.read(cx);
                let i = a.model.borrow().tabs.len().saturating_sub(1);
                a.model.borrow().tabs[i]
                    .payload
                    .editor
                    .read(cx)
                    .line_count()
            })
        );
    }
}

/// 基准（ignored，release）：隔离测量大列表「统一高度重铺」的原始开销——正是旧的
/// 一次性 defer 补建/量程自愈会用到的操作（现大文档路径已改分帧增长 + 按需实测，
/// 不再调用）。运行：
/// `cargo test --release -- --ignored bench_reset_uniform_height --nocapture`
#[gpui::test]
#[ignore]
async fn bench_reset_uniform_height(cx: &mut TestAppContext) {
    init_test(cx);
    for n in [16_000usize, 169_721] {
        let ls = gpui::ListState::new(1, gpui::ListAlignment::Top, gpui::px(16.));
        let mut best_new = u128::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            ls.reset_with_uniform_height(n, gpui::px(21.5));
            best_new = best_new.min(t.elapsed().as_micros());
        }
        let mut best_two = u128::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            ls.reset(n);
            let _ = ls.clone().with_uniform_item_height(gpui::px(21.5));
            best_two = best_two.min(t.elapsed().as_micros());
        }
        println!(
            "【reset_with_uniform_height】 n={n}: 单趟 new={}µs, 旧两趟(reset+uniform)={}µs",
            best_new, best_two
        );
        let _ = cx;
    }
}

/// 回归：两段式打开大 md 后，**纵向滚动条量程必须健康**（拖到底可到全文末尾）。
/// 历史根因：gpui 在布局宽度变化时清空 ListState 全部 size_hint，依赖
/// `max_offset_for_scrollbar()` 的量程坍缩到 ~0，拖到底也滚不到底（曾以「64px
/// 量化 + ensure_uniform_hint 重挂 + notify 多画一帧」绕开/自愈，均已删除）。
/// 现状（M1.3 P7）：编辑器恒走确定性像素模型（`list_max_offset` = 全文条目数 ×
/// 行高 − 视口），与 gpui 换宽清 size_hint **无关**，量程恒健康；本测试的
/// notify + refresh 只驱动一次真实布局让 `viewport_bounds` 落定，再读量程验证。
#[gpui::test]
async fn opens_large_md_keeps_vertical_scrollbar_healthy(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "gpui-scroll-healthy-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let mut content = format!("{}\n", "x".repeat(8000));
    content.push_str(
        &(0..5000)
            .map(|i| format!("# 大标题 {i}\n\n这是第 {i} 段正文，包含 *强调* 与 `code`。\n\n"))
            .collect::<String>(),
    );
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试文件应超过后台打开阈值"
    );
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    // 等待完整流程（快段 + 慢段 finish），并通过 refresh 驱动「重挂统一高度提示后
    // 的多画一帧」（gpui 测试里 notify 不会自动重画，需 refresh；真实应用由帧循环）。
    let mut frames = 0;
    loop {
        cx.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        let done = cx.update(|_, cx| app.read(cx).open_finish_count >= 1);
        if done && frames > 6 {
            break;
        }
        frames += 1;
        if frames > 120 {
            break;
        }
    }
    // 打开即默认进入 WYSIWYG：退出到「源码编辑区 + 右栏预览」分屏态（本用例断言编辑
    // 区与右栏预览纵向量程健康；WYSIWYG 所见即所得模式下右栏预览不渲染、量程不计）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    for _ in 0..8 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
    let (lines, lh) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
        (ed.line_count(), ed.test_metrics().1)
    });
    // 量程 = 确定性像素模型（`list_max_offset` = 全文条目数 × 行高 − 视口），与
    // gpui 换宽清 size_hint 无关（`ensure_uniform_hint` 已删除）。notify + refresh
    // 只驱动一次真实布局让 `viewport_bounds` 落定，再读 `list_max_offset` 验证。
    let ed_ent = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i].payload.editor.clone()
    });
    cx.update(|_, cx| {
        ed_ent.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    let _ = cx.cx.refresh();
    cx.run_until_parked();
    let (mo, vh) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let ed = a.model.borrow().tabs[i].payload.editor.read(cx);
        (ed.list_max_offset(), ed.list_viewport_height())
    });
    let expected = (lines.saturating_sub(1)) as f32 * lh - vh;
    assert!(
        mo > expected * 0.9,
        "编辑器量程在再次渲染时应自愈（max_off={mo:.0}，预期≈{expected:.0}）"
    );
    // 预览初始应在顶部（同步开启前的基线；大文档装好后预览停在开头）。
    let top0 = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        (-a.model.borrow().tabs[i].payload.md_wy_vscroll.offset().y).as_f32()
    });
    assert!(top0 >= -0.5, "预览初始应在顶部（top0={top0:.0}px）");
    // 编辑器「拖到底」：模拟 VerticalScrollHandle.start_drag 的重铺+冻结+拖底，
    // 断言拖到底后最后内容可见。此后编辑区与预览区经滚动同步联动（预览跟随）。
    let els = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i]
            .payload
            .editor
            .read(cx)
            .test_list_state()
    });
    els.reset_with_uniform_height(lines, gpui::px(lh));
    els.scrollbar_drag_started();
    els.set_offset_from_scrollbar(gpui::Point::new(gpui::px(0.), gpui::px(-10_000_000.)));
    cx.run_until_parked();
    let _ = cx.cx.refresh();
    cx.run_until_parked();
    let eix = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i]
            .payload
            .editor
            .read(cx)
            .test_list_state()
            .logical_scroll_top()
            .item_ix
    });
    assert!(
        lines.saturating_sub(eix) <= 50,
        "编辑器拖到底应到达最后内容（滚动顶行 item_ix={eix}/{lines}）"
    );
    // 预览侧（A2：统一组件 WyEditor 宿主）量程同样须健康：大文档装好后宿主
    // `#md-wy-scroll` 的量程必须远超视口（>0），不能坍缩——否则预览滚动条拖不到底。
    let (wy_loaded, max_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        let t = &a.model.borrow().tabs[i];
        let vh = &t.payload.md_wy_vscroll;
        (
            t.payload
                .md_wy
                .as_ref()
                .map(|w| w.read(cx).is_loaded())
                .unwrap_or(false),
            vh.max_offset().y.as_f32(),
        )
    });
    assert!(
        wy_loaded,
        "大文档 WyEditor 预览应完成装配（下一帧渲染即出内容）"
    );
    assert!(
        max_off > 50.0,
        "预览纵向量程不应坍缩（max_off={max_off:.0}px，应≈全篇块高之和）"
    );
    // 注：编辑器在上一段已被「拖到底」，预览随滚动同步联动不再停于顶部——
    // 「初始在顶部」基线已在上方（编辑器拖底之前）单独断言过；这里只看量程健康。
    // 确定性「拖到底」回归（用户实测：内置滚动条在量程坍缩/未自愈时开始拖会冻结
    // 旧值 → 拖不到真正的底部）。直接推宿主滚动句柄到底，断言实际落到了末端附近。
    cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i]
            .payload
            .md_wy_vscroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(-1_000_000.)));
    });
    cx.run_until_parked();
    let _ = cx.cx.refresh();
    cx.run_until_parked();
    let bottom_off = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().tabs.len().saturating_sub(1);
        a.model.borrow().tabs[i]
            .payload
            .md_wy_vscroll
            .offset()
            .y
            .as_f32()
    });
    assert!(
        bottom_off < -max_off * 0.9,
        "预览拖到底应接近真正的底部（offset={bottom_off:.0}，max_off={max_off:.0}）"
    );
    let _ = std::fs::remove_file(&dir);
}

/// 编码感知打开（GBK/GB18030）：内存构造 GBK 字节写临时文件 → 打开 → 正文被正确解码为
/// UTF-8 文本（可读中文），且选项卡 `source_encoding` 记录 GB18030（保存按此回写）。
#[gpui::test]
async fn gbk_open_decodes_content_and_records_encoding(cx: &mut TestAppContext) {
    use encoding_rs::GB18030;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let text = "从前有座寻仙山，山上有座庙……\n第二行 中文测试\n";
    let gbk = GB18030.encode(text).0.into_owned();
    let p = std::env::temp_dir().join(format!("gpui-gbk-open-{}.txt", std::process::id()));
    std::fs::write(&p, &gbk).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (content, src_enc, status_ok) = cx.update(|_w, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().active_tab;
        (
            a.model.borrow().tabs[i]
                .payload
                .editor
                .read(cx)
                .value()
                .to_string(),
            a.model.borrow().tabs[i].payload.source_encoding,
            a.model.borrow().status_ok,
        )
    });
    assert!(status_ok, "GBK 打开不应置失败状态");
    assert_eq!(content, text, "GBK（GB18030）正文应被正确解码为 UTF-8 文本");
    assert_eq!(src_enc, Some(GB18030), "选项卡应记录源编码 GB18030");
    let _ = std::fs::remove_file(&p);
}

/// 保编码保存 roundtrip：打开 GBK → 编辑内容 → 保存 → 磁盘字节按 GB18030 转回
/// （含新增中文行），无 UTF-8/GBK BOM。
#[gpui::test]
async fn gbk_edit_save_roundtrips_original_encoding(cx: &mut TestAppContext) {
    use encoding_rs::GB18030;
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let original = "第一行原文\n第二行中文\n";
    let mut edited = String::from("新增一行在前\n");
    edited.push_str(original);
    let p = std::env::temp_dir().join(format!("gpui-gbk-save-{}.txt", std::process::id()));
    std::fs::write(&p, GB18030.encode(original).0).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_w, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|_w, cx| {
        app.update(cx, |app, cx| {
            app.model.borrow().tabs[idx]
                .payload
                .editor
                .update(cx, |ed, _| ed.set_text(&edited));
        });
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let saved = cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(saved, "保存应成功");
    let disk = std::fs::read(&p).unwrap();
    let expect = GB18030.encode(&edited).0.into_owned();
    assert_eq!(
        disk, expect,
        "保存后磁盘字节应按 GB18030 转回（编辑后 roundtrip）"
    );
    assert!(
        !disk.starts_with(&[0xEF, 0xBB, 0xBF]),
        "GB18030 保存不应带 UTF-8 BOM"
    );
    let _ = std::fs::remove_file(&p);
}

/// 保存是**原子写**（tmp + fsync + rename）：① 保存后目录无 `.tmp` 残留半截文件；
/// ② 连续两次保存磁盘内容均为最终编辑态（rename 覆盖，不留旧内容）；
/// ③ 目标文件只读/目录不可写 → `save_tab` 返回 false 且不残留 tmp。
#[gpui::test]
async fn save_is_atomic_no_tmp_residue(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join(format!("vuick-atomic-save-{}.txt", std::process::id()));
    std::fs::write(&p, "初稿").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_w, cx| app.read(cx).model.borrow().active_tab);
    // 编辑两轮：保存 → 再编辑 → 再保存。
    cx.update(|_w, cx| {
        app.update(cx, |app, cx| {
            app.model.borrow().tabs[idx]
                .payload
                .editor
                .update(cx, |ed, _| ed.set_text("第一稿"));
        });
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    assert!(
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx))),
        "首次保存应成功"
    );
    cx.update(|_w, cx| {
        app.update(cx, |app, cx| {
            app.model.borrow().tabs[idx]
                .payload
                .editor
                .update(cx, |ed, _| ed.set_text("第二稿终态"));
        });
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    assert!(
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx))),
        "二次保存应成功"
    );
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        "第二稿终态",
        "磁盘应为最后一次保存的完整内容（rename 覆盖不留旧内容）"
    );
    let residue: Vec<_> = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .contains("vuick-atomic-save")
        })
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        residue.is_empty(),
        "保存后不应残留 .tmp 半截文件：{residue:?}"
    );
    let _ = std::fs::remove_file(&p);
}

/// UTF-16 LE / BE 带 BOM 打开：正文去 BOM 正确，且选项卡记录对应编码（保存回原编码）。
#[gpui::test]
async fn utf16_bom_open_strips_bom_and_records_encoding(cx: &mut TestAppContext) {
    use encoding_rs::{UTF_16BE, UTF_16LE};
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    for (name, enc, expected_enc) in [
        ("gpui-u16le-open.txt", UTF_16LE, Some(UTF_16LE)),
        ("gpui-u16be-open.txt", UTF_16BE, Some(UTF_16BE)),
    ] {
        let text = "你好，UTF-16 世界\n第二行结尾没有换行。";
        // 真 UTF-16 码元：encoding_rs `Encoding::encode()` 对 UTF-16 降级输出 UTF-8。
        let le = enc == UTF_16LE;
        let mut body = Vec::with_capacity(text.len() * 2);
        for u in text.encode_utf16() {
            let b = if le { u.to_le_bytes() } else { u.to_be_bytes() };
            body.extend_from_slice(&b);
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(if le { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
        bytes.extend_from_slice(&body);
        let p = std::env::temp_dir().join(name);
        std::fs::write(&p, &bytes).unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (content, src_enc, status_ok) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            (
                a.model.borrow().tabs[i]
                    .payload
                    .editor
                    .read(cx)
                    .value()
                    .to_string(),
                a.model.borrow().tabs[i].payload.source_encoding,
                a.model.borrow().status_ok,
            )
        });
        assert!(status_ok, "{name} 打开不应置失败状态");
        assert_eq!(content, text, "{name} 应去 BOM 并正确解码");
        assert_eq!(src_enc, expected_enc, "{name} 应记录源编码");
        let _ = std::fs::remove_file(&p);
    }
}

/// 大文档 UTF-8 流式打开回归（首块边界劈开中文三字节）：>256KB 纯 UTF-8 文件，首块
/// 探针恰在 3 字节字符中段截断（error_len==None），不得误判成 GB18030——正文必须
/// 字节级一致，`source_encoding` 为 None（纯 UTF-8）。
#[gpui::test]
async fn large_utf8_streaming_not_misdetected_when_chunk_splits_multibyte(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // 600KB / 无换行：字节下标 262144 % 3 == 1 → 首块探针恰好截在「标」三字节中段。
    let content = "标".repeat(200_000);
    assert!(
        content.len() > 256 * 1024,
        "测试内容应远超首块下限（实际 {} B）",
        content.len()
    );
    let dir = std::env::temp_dir().join(format!(
        "gpui-utf8-stream-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::write(&dir, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(dir.to_str().unwrap(), window, cx)
        });
    });
    let mut frames = 0;
    loop {
        cx.run_until_parked();
        let ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().tabs.len().saturating_sub(1);
            !a.model.borrow().tabs[i].payload.loading_lock
                && a.model.borrow().tabs[i].payload.source_encoding == None
                && a.model.borrow().tabs[i].payload.editor.read(cx).value() == content
        });
        if ready {
            break;
        }
        frames += 1;
        if frames > 2000 {
            panic!("大 UTF-8 流式打开超时：未装配成完整一致内容");
        }
    }
    let _ = std::fs::remove_file(&dir);
}

/// 打开失败语义（编码兜底也拒收）：GB18030 对 0xFF 拒收 → `report_open_failure` 置失败
/// 状态、弹通知、**不新增坏标签页**（同步小文件路径）。
#[gpui::test]
async fn non_utf8_undecodable_reports_failure(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = std::env::temp_dir().join(format!("gpui-undecodable-{}.txt", std::process::id()));
    std::fs::write(&p, [0xFF, 0xFF, 0xFF, 0xFF]).unwrap();
    let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (status_ok, tabs_after, notifs) = cx.update(|_w, cx| {
        let a = app.read(cx);
        (
            a.model.borrow().status_ok,
            a.model.borrow().tabs.len(),
            a.notifications.len(),
        )
    });
    assert!(!status_ok, "GB18030 拒收字节应置失败状态");
    assert_eq!(tabs_after, tabs_before, "打开失败不应新增坏标签页");
    assert_eq!(notifs, 1, "打开失败应推送一条通知");
    let _ = std::fs::remove_file(&p);
}

/// EPUB 后台异步打开的效果断言（K37：后台派生结果必须真实落到可见状态）：
/// `open_file` 走 `open_epub_async`（后台 executor 解析 + 回传 load_epub）；推进时钟后
/// 选项卡必须**已装载**（`epub_images`/`epub_notes` 非空、`reader` 非 None、非占位卡），
/// 而非仍停留在「正在解析」占位态——验证异步回传链路完整。
#[gpui::test]
async fn epub_async_open_loads_content_into_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let epub =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/测试epub.epub");
    assert!(epub.exists(), "测试 EPUB 应存在（target/测试epub.epub）");
    let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(epub.to_str().unwrap(), window, cx)
        });
    });
    // 异步回传：反复推进直到装载完成（后台 executor + 主线程 update_window_entity 落地）。
    let mut loaded = false;
    for _ in 0..2000 {
        cx.run_until_parked();
        let (n_tabs, images, _notes, has_md) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let last = m.tabs.len().checked_sub(1).and_then(|i| m.tabs.get(i));
            let t = last.map(|t| &t.payload);
            (
                m.tabs.len(),
                t.map(|p| p.epub_images.len()).unwrap_or(0),
                t.map(|p| p.epub_notes.len()).unwrap_or(0),
                t.map(|p| !p.content.trim().is_empty()).unwrap_or(false),
            )
        });
        if n_tabs == tabs_before + 1 && images > 0 && has_md {
            loaded = true;
            break;
        }
    }
    assert!(
        loaded,
        "EPUB 后台解析结果应落到选项卡（images>0 且有正文，非占位卡）"
    );
    let final_state = cx.update(|_w, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let i = m.tabs.len() - 1;
        let p = &m.tabs[i].payload;
        let path_ok = p.file_path.as_deref().is_some_and(|f| f == epub.as_path());
        (p.epub_images.len(), p.epub_notes.len(), path_ok)
    });
    assert!(final_state.0 > 0, "EPUB 图片表应已装载");
    assert!(final_state.2, "选项卡 file_path 应指向打开的 epub");
    let _ = final_state.1;
}

/// P0 复现：对**图片选项卡**执行保存（`save_tab`，即 Ctrl+S 同路径）→ 原始图片文件
/// 被原子覆写成 **0 字节空文件**。
///
/// 根因：图片/视频/EPUB 类选项卡经 `reset_common_tab_fields` 置 `readonly_preview=true`
/// + 编辑区文本置空（file_ops.rs:1199-1213）；`save_tab` 只对 `MediaReader::Pdf` 设了
/// 保护分支（file_ops.rs:1600-1612），其余媒体卡落入 `tab_effective_text` = "" →
/// `write_to_path(idx, p, "", cx)` **原子覆写原始文件为空**（file_ops.rs:1620-1621）。
///
/// 断言：保存后磁盘上的原始图片文件字节必须与打开前完全一致（非空、未被文本保存覆写）。
#[gpui::test]
async fn saving_image_tab_does_not_truncate_source_file(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // 1×1 RGB PNG（70 字节，合法小图）：签名 + IHDR(1×1/8bit/RGB) + IDAT + IEND。
    // 字节由 base64 `iVBORw0KGgo…` 解码得到，实为合法 PNG（image 可直接解码）。
    const PNG_1X1: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 252, 207, 192, 80,
        15, 0, 4, 133, 1, 128, 132, 169, 140, 33, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let dir = std::env::temp_dir().join(format!("vuick-app-img-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("a.png");
    std::fs::write(&p, PNG_1X1).unwrap();
    // 走真实打开路径（open_file → is_image_path → make_tab + load_media(Image)），
    // 端到端锁定「用户对图片卡按 Ctrl+S 会破坏原始文件」这一可观测事实。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..8 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_w, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|_w, cx| {
        let a = app.read(cx);
        let t = &a.model.borrow().tabs[idx];
        assert!(
            t.payload.readonly_preview,
            "图片选项卡应为 readonly_preview"
        );
        assert!(
            matches!(t.payload.reader, MediaReader::Image(_)),
            "活动选项卡应是图片查看器"
        );
        assert_eq!(
            t.payload.editor.read(cx).value().to_string(),
            "",
            "图片卡编辑区应为空（readonly_preview 语义）"
        );
    });
    // 用户按 Ctrl+S：`save` → `save_tab(idx)`（与保存菜单/快捷键同一条生产路径）。
    let _saved = cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    for _ in 0..4 {
        cx.run_until_parked();
    }
    let disk = std::fs::read(&p).unwrap_or_default();
    assert!(
        !disk.is_empty(),
        "保存图片选项卡不得把原始图片文件覆写为空（文件被写成了 0 字节）"
    );
    assert_eq!(
        disk, PNG_1X1,
        "保存图片选项卡后原始图片文件字节必须保持不变（不得被文本保存覆写）"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P0-A1 守卫泛化：只读预览（图片/视频/EPUB）的「保存」一律不落盘——三种媒体形态的
/// 共同标记只有 `readonly_preview`（`reset_common_tab_fields` 同源置位），不依赖真实
/// 媒体夹具。本测试在普通文本卡上**强制**置该标志模拟统一只读形态：`save_tab` 返回
/// true（视为已保存）且源文件与编辑区文本字节不变；`save_tab_as` 返回 false（封口，
/// 不弹另存为对话框、不写盘）。
#[gpui::test]
async fn saving_readonly_preview_tab_never_truncates(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!("vuick-app-ro-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("doc.txt");
    std::fs::write(&p, "原文内容\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_w, cx| app.read(cx).model.borrow().active_tab);
    // 强制置只读预览标志，模拟图片/视频/EPUB 的统一只读形态（编辑区皆空、仅此标志区分）。
    cx.update(|_w, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        m.tabs[idx].payload.readonly_preview = true;
    });
    // 编辑区填一段文本：若守卫缺失将被 `write_to_path` 覆写成该文本（文本卡非空更易证伪）。
    cx.update(|_w, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[idx].payload.editor.clone();
        ed.update(cx, |ed, _| ed.set_text("若被保存会覆写源文件\n"));
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let saved = cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(saved, "只读预览保存应视为已保存（返回 true，不落盘）");
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let disk = std::fs::read(&p).unwrap_or_default();
    assert_eq!(disk, "原文内容\n".as_bytes(), "只读预览保存不得覆写源文件");
    // 另存为封口：同步返回 false（先于任何对话框/写盘）。
    let saved_as =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab_as(idx, window, cx)));
    assert!(!saved_as, "只读预览另存为应封口返回 false（不写盘）");
    let disk2 = std::fs::read(&p).unwrap_or_default();
    assert_eq!(
        disk2,
        "原文内容\n".as_bytes(),
        "只读预览另存为后源文件也不得变化"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P0-1/P1-4/P1-5 判别回归：渐进加载未完成（首块已挂 + loading_lock）时
/// 保存/另存为/目录复制/移到新窗口/拖出/拔出全部拒绝且不落盘、不改 tab；
/// preview OFF→ON（EOF 前）必须清旧 early/pending_full，EOF 后新 md_wy 装全文。
#[gpui::test]
async fn large_md_loading_rejects_writes_copy_move_and_preview_off_on_recovers(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let slots_before = cx.update(|_, cx| app.read(cx).model.borrow().collect_session_data(&*cx).1);
    let p = large_md_review_path("loading-guards", "md");
    // > 首块(256KB) + 通道容量(4)×1MB：确定性截获 EOF 前加载窗口。
    let content = large_md_review_content("loading-guards", 42_000);
    assert!(
        content.len() > 5 * 1024 * 1024,
        "测试 md 应超过首块 + 4 个后续块（通道背压）阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    let disk_before = std::fs::read(&p).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && t.payload.loading_lock
                && !t.payload.editor.read(cx).value().is_empty()
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应在 pending 首块已挂载且仍在加载时验证拒绝");
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);

    // tab_effective_text 防御：加载锁期不返回空/prefix 冒充有效正文。
    let effective = cx.update(|_, cx| app.read(cx).model.borrow().tab_effective_text(idx, &*cx));
    assert!(
        effective.is_empty(),
        "加载中 tab_effective_text 不得返回 prefix"
    );

    // 保存 / 另存为拒绝且磁盘字节不变。
    let saved = cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(!saved, "加载未完成时保存必须拒绝");
    assert_eq!(
        std::fs::read(&p).unwrap(),
        disk_before,
        "拒绝保存不得改磁盘"
    );
    let status_after_save = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (m.status_ok, m.status.to_string())
    });
    assert!(!status_after_save.0, "拒绝保存应置失败状态");
    assert!(!status_after_save.1.is_empty(), "拒绝保存应有可见状态文案");
    let saved_as =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab_as(idx, window, cx)));
    assert!(!saved_as, "加载未完成时另存为必须拒绝");
    assert_eq!(
        std::fs::read(&p).unwrap(),
        disk_before,
        "拒绝另存为不得改磁盘"
    );

    // 会话：文件型只记路径，未为加载中 tab 新建空/prefix 槽位。
    let (manifest, slots) =
        cx.update(|_, cx| app.read(cx).model.borrow().collect_session_data(&*cx));
    assert_eq!(
        slots, slots_before,
        "加载中会话保存不得新增空/prefix 未命名槽位"
    );
    assert!(
        manifest.tabs.iter().any(|t| matches!(
            t,
            session_store::SessionTab::File { path } if path == &p
        )),
        "文件型加载中 tab 应只保留路径"
    );

    // 复制到新窗口 / 拔出：拒绝且 tab 集合、活动下标不变。
    let tabs_before_copy = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (m.tabs.len(), m.active_tab)
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.tab_copy_to_new_window(idx, window, cx));
    });
    let tabs_after_copy = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (m.tabs.len(), m.active_tab)
    });
    assert_eq!(
        tabs_after_copy, tabs_before_copy,
        "加载中复制到新窗口应拒绝且不建副本/新窗"
    );
    let taken = cx.update(|_, cx| app.update(cx, |app, _| app.take_tab_payload(idx).is_none()));
    assert!(taken, "加载中 take_tab_payload 必须返回 None");
    assert_eq!(
        cx.update(|_, cx| app.read(cx).model.borrow().tabs.len()),
        tabs_before_copy.0,
        "加载中拔出不得移除 tab"
    );

    // 移入新窗口 / 拖出：拒绝且收尾拖拽状态（tab_dragging/armed/插入线/ghost）。
    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        m.tab_dragging = Some(idx);
        m.drag_outside_armed = true;
        m.tab_reorder_target = Some(0);
        m.tab_drag_grab = Some(gpui::Point::default());
        m.drag_ghost_visible = true;
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.tab_move_to_new_window(idx, window, cx));
    });
    let (tabs_len, active, dragging, armed, target, grab, ghost_visible) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (
            m.tabs.len(),
            m.active_tab,
            m.tab_dragging,
            m.drag_outside_armed,
            m.tab_reorder_target,
            m.tab_drag_grab,
            m.drag_ghost_visible,
        )
    });
    assert_eq!(tabs_len, tabs_before_copy.0, "加载中移入新窗口不得搬走 tab");
    assert_eq!(active, tabs_before_copy.1, "加载中拒绝移窗不得改活动 tab");
    assert_eq!(dragging, None, "拒绝移窗后 tab_dragging 应清");
    assert!(!armed, "拒绝移窗后 drag_outside_armed 应清");
    assert_eq!(target, None, "拒绝移窗后 tab_reorder_target 应清");
    assert_eq!(grab, None, "拒绝移窗后 tab_drag_grab 应清");
    assert!(!ghost_visible, "拒绝移窗后 drag_ghost_visible 应清");

    cx.update(|_, cx| {
        let a = app.read(cx);
        let mut m = a.model.borrow_mut();
        m.tab_dragging = Some(idx);
        m.drag_outside_armed = true;
        m.tab_reorder_target = Some(0);
        m.drag_ghost_visible = true;
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.release_tab_drag_outside(window, gpui::Point::new(px(40.), px(40.)), cx)
        });
    });
    let (tabs_len2, dragging2, armed2, target2, ghost_visible2) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (
            m.tabs.len(),
            m.tab_dragging,
            m.drag_outside_armed,
            m.tab_reorder_target,
            m.drag_ghost_visible,
        )
    });
    assert_eq!(
        tabs_len2, tabs_before_copy.0,
        "加载中窗外松手不得拆窗/搬走 tab"
    );
    assert_eq!(dragging2, None, "窗外松手拒绝后 tab_dragging 应清");
    assert!(!armed2, "窗外松手拒绝后 drag_outside_armed 应清");
    assert_eq!(target2, None, "窗外松手拒绝后 tab_reorder_target 应清");
    assert!(!ghost_visible2, "窗外松手拒绝后 ghost 可见态应清");

    // preview OFF 清旧 early/pending_full；EOF 前 ON 后新 md_wy 仍应在 EOF 装全文。
    let early_before_off = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .payload
            .md_wy_install
            .early
    });
    assert!(
        matches!(
            early_before_off,
            Some(crate::app::MdWyEarly::Pending { .. }) | Some(crate::app::MdWyEarly::Done)
        ),
        "首块挂载后提前解析应已启动或完成，实际 {early_before_off:?}"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let (preview_off, md_none, early_off, pending_full_off, lock_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.preview_on,
            t.payload.md_wy.is_none(),
            t.payload.md_wy_install.early,
            t.payload.md_wy_install.pending_full,
            t.payload.loading_lock,
        )
    });
    assert!(!preview_off, "preview OFF 应生效");
    assert!(md_none, "preview OFF 应释放 md_wy 实体");
    assert_eq!(early_off, None, "preview OFF 必须清旧 early 状态");
    assert_eq!(pending_full_off, None, "preview OFF 必须清旧 pending_full");
    assert!(lock_off, "EOF 前 preview OFF 不应清 loading_lock");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let (preview_on, md_some, early_on, pending_full_on, lock_on) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.preview_on,
            t.payload.md_wy.is_some(),
            t.payload.md_wy_install.early,
            t.payload.md_wy_install.pending_full,
            t.payload.loading_lock,
        )
    });
    assert!(preview_on && md_some, "EOF 前 preview ON 应重建 md_wy");
    assert_eq!(early_on, None, "重建后不得残留旧 early");
    assert_eq!(pending_full_on, None, "重建后不得残留旧 pending_full");
    assert!(lock_on, "EOF 前仍应保持加载锁");

    let mut done = false;
    for _ in 0..800 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            a.open_finish_count >= 1
                && m.tabs.get(idx).is_some_and(|t| {
                    let ed = t.payload.editor.read(cx);
                    !t.payload.loading_lock
                        && !ed.is_readonly()
                        && ed.value() == content
                        && t.payload.md_wy.as_ref().is_some_and(|w| {
                            let w = w.read(cx);
                            w.is_loaded() && w.text() == content
                        })
                })
        });
        if done {
            break;
        }
    }
    assert!(
        done,
        "EOF 前 preview OFF→ON 后，EOF 必须以全文安装新 md_wy（不得残留 prefix）"
    );
    // EOF 解锁后保存恢复可用（且全文字节不变）。
    let saved_after =
        cx.update(|window, cx| app.update(cx, |app, cx| app.save_tab(idx, window, cx)));
    assert!(saved_after, "EOF 解锁后保存应恢复可用");
    assert_eq!(std::fs::read(&p).unwrap(), disk_before);
    let _ = std::fs::remove_file(&p);
}

/// P0-2/P1-3 判别回归：loading_lock 首块前即置位并同步 CodeEditor readonly；
/// 首块前/后 live OFF 后手动 ON 被拒；首块后真实 Paste/程序化 insert 被拒且状态
/// 不变；EOF 解锁后保存/编辑/手动 ON 恢复。
#[gpui::test]
async fn large_md_before_first_chunk_loading_lock_blocks_live_and_edit(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let slots_before = cx.update(|_, cx| app.read(cx).model.borrow().collect_session_data(&*cx).1);
    let p = large_md_review_path("before-chunk-lock", "md");
    let content = large_md_review_content("before-chunk-lock", 42_000);
    assert!(
        content.len() > 5 * 1024 * 1024,
        "测试 md 应超过首块 + 4 个后续块（通道背压）阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    // 打开动作同步返回：首块尚未挂载，但加载锁/只读已就位。
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let (lock_before, readonly_before, editor_empty, pending_before, live_before, path_none) = cx
        .update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.loading_lock,
                t.payload.editor.read(cx).is_readonly(),
                t.payload.editor.read(cx).value().is_empty(),
                t.live_open_pending.is_some(),
                t.live_edit,
                t.payload.file_path.is_none(),
            )
        });
    assert!(lock_before, "首块前 loading_lock 应已置位");
    assert!(
        readonly_before,
        "首块前 CodeEditor readonly 应已同步为 true"
    );
    assert!(editor_empty, "首块前编辑区应为空");
    assert!(
        pending_before && live_before,
        "大 md 打开应默认 pending live"
    );
    assert!(path_none, "首块前 file_path 尚未回填");

    // 首块前会话保存不得把加载中 tab 落成空未命名槽位。
    let (manifest, slots) =
        cx.update(|_, cx| app.read(cx).model.borrow().collect_session_data(&*cx));
    assert_eq!(slots, slots_before, "首块前不得写出空未命名槽位");
    assert!(
        !manifest.tabs.iter().any(|t| matches!(
            t,
            session_store::SessionTab::File { path } if path == &p
        )),
        "首块前路径未知，不应伪装成文件型 tab"
    );

    // 首块前 live OFF（取消 pending）→ 手动 ON 必须拒绝（不得以空源码建 live2）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let (pending_off, live_edit_off, live2_off, lock_off, readonly_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.live2.is_some(),
            t.payload.loading_lock,
            t.payload.editor.read(cx).is_readonly(),
        )
    });
    assert!(
        !pending_off && !live_edit_off && !live2_off,
        "首块前 OFF 应取消 pending 并退出 live"
    );
    assert!(
        lock_off && readonly_off,
        "取消 pending 不得提前解锁/解除只读"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let (live_edit_on, live2_on, lock_on, readonly_on, status_ok_on) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_edit,
            t.live2.is_some(),
            t.payload.loading_lock,
            t.payload.editor.read(cx).is_readonly(),
            m.status_ok,
        )
    });
    assert!(
        !live_edit_on && !live2_on,
        "首块前手动 live ON 必须拒绝（不得建 loaded live2）"
    );
    assert!(lock_on && readonly_on, "拒绝 ON 后仍保持加载锁/只读");
    assert!(!status_ok_on, "拒绝 ON 应有失败状态提示");

    // 泵到首块已挂载（EOF 前）：prefix 可见但禁止任何源码编辑。
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            t.payload.loading_lock
                && !t.payload.editor.read(cx).value().is_empty()
                && t.live_open_pending.is_none()
                && t.live2.is_none()
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应到达首块已挂载且仍在加载的窗口（live 已 OFF）");
    let (prefix, version_before, dirty_before, readonly_partial) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value().to_string(),
            t.payload.edit_version,
            t.payload.dirty,
            t.payload.editor.read(cx).is_readonly(),
        )
    });
    assert!(readonly_partial, "首块挂载后加载锁期源码编辑区仍应只读");
    // 真实焦点 + Paste：加载锁期源编辑区/根 PasteNormalized 均不得改动正文。
    // 用原始 window.dispatch_action（不经会排空后台任务的便捷入口）以停留在加载窗口。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("LOADING_PASTE".to_string()));
    cx.update(|window, cx| {
        let fh = app.read(cx).editor_focus_handle(cx);
        window.focus(&fh, cx);
        window.dispatch_action(Box::new(crate::actions::Paste), cx);
    });
    // 程序化 insert_text 同门拒绝。
    let editor = cx.update(|_, cx| app.read(cx).model.borrow().tabs[idx].payload.editor.clone());
    cx.update(|_, cx| editor.update(cx, |ed, cx| ed.insert_text("LOADING_INSERT", cx)));
    let (after_prefix, version_after, dirty_after, still_loading_after_reject) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.editor.read(cx).value().to_string(),
                t.payload.edit_version,
                t.payload.dirty,
                t.payload.loading_lock,
            )
        });
    assert!(
        still_loading_after_reject,
        "拒绝编辑断言应仍在 EOF 前加载窗口"
    );
    assert_eq!(
        after_prefix, prefix,
        "加载锁期 Paste/程序化插入不得改源码 prefix"
    );
    assert_eq!(
        version_after, version_before,
        "加载锁期编辑不得推进 edit_version"
    );
    assert!(!dirty_after && !dirty_before, "加载锁期不得置脏");

    // EOF：全文换装 + 解锁/解除只读；之后手动 live ON 正常工作。
    let mut done = false;
    for _ in 0..800 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            a.open_finish_count >= 1
                && m.tabs.get(idx).is_some_and(|t| {
                    let ed = t.payload.editor.read(cx);
                    !t.payload.loading_lock && !ed.is_readonly() && ed.value() == content
                })
        });
        if done {
            break;
        }
    }
    assert!(done, "EOF 应完成全文换装并解锁编辑/解除只读");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let mut live_ok = false;
    for _ in 0..600 {
        cx.run_until_parked();
        live_ok = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                t.live_edit
                    && t.live2.as_ref().is_some_and(|l| {
                        let l = l.read(cx);
                        l.is_loaded() && l.is_editable() && l.text() == content
                    })
            })
        });
        if live_ok {
            break;
        }
    }
    assert!(live_ok, "EOF 后手动 live ON 应能装配全文 WYSIWYG");
    let _ = std::fs::remove_file(&p);
}

/// P2-6 判别回归（等价状态）：early 全文与 EOF 源长度不一致 → 长度相等守卫
/// 永不满足；必须带守卫重喂当前编辑区全文并最终安装 live2（不得永久 pending）。
#[gpui::test]
async fn large_md_early_length_mismatch_refeeds_and_installs_live(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let full = large_md_review_content("mismatch-full", 4800);
    let early = large_md_review_content("mismatch-early", 2200);
    assert!(
        full.len() > 512 * 1024 && early.len() != full.len(),
        "夹具应超异步整篇门槛且长度不同：full={} early={}",
        full.len(),
        early.len()
    );
    let p = large_md_review_path("early-length-mismatch", "md");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            {
                let m = app.model.borrow();
                let editor = m.tabs[idx].payload.editor.clone();
                editor.update(cx, |ed, _| ed.set_text(&full));
            }
            {
                let mut m = app.model.borrow_mut();
                let t = &mut m.tabs[idx];
                t.payload.file_path = Some(p.clone());
                t.payload.preview_on = true;
                t.payload.loading_lock = false;
            }
            app.ensure_md_wy(idx, window, cx, false);
            let wy = app.model.borrow().tabs[idx]
                .payload
                .md_wy
                .clone()
                .expect("md_wy 应已建");
            // 等价「early 全文已装但内容/长度与 EOF 源码不同」。
            wy.update(cx, |w, _| w.set_source_text(&early));
            app.model.borrow_mut().tabs[idx].payload.md_wy_install.early =
                Some(crate::app::MdWyEarly::Done);
            app.model.borrow_mut().tabs[idx]
                .payload
                .md_wy_install
                .pending_full = None;
            app.enter_live_pending_for_tab(idx, window, cx);
            app.model.borrow_mut().tabs[idx]
                .live_open_pending
                .as_mut()
                .expect("应已建 pending")
                .source_ready = true;
            app.try_install_pending_live_from_md_wy(idx, cx);
        });
    });
    let mut done = false;
    for _ in 0..800 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                let ed = t.payload.editor.read(cx);
                let md = t.payload.md_wy.as_ref().is_some_and(|w| {
                    let w = w.read(cx);
                    w.is_loaded() && w.text() == full
                });
                let live = t.live2.as_ref().is_some_and(|l| {
                    let l = l.read(cx);
                    l.is_loaded() && l.is_editable() && l.text() == full
                });
                ed.value() == full
                    && md
                    && live
                    && t.live_open_pending.is_none()
                    && t.payload.md_wy_install.pending_full.is_none()
            })
        });
        if done {
            break;
        }
    }
    assert!(
        done,
        "early 长度失配后应重喂全文、清 pending 并最终安装 live2 全文"
    );
    let (early_after, line_count, char_count) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.md_wy_install.early,
            t.payload.line_count,
            t.payload.char_count,
        )
    });
    assert_eq!(early_after, None, "长度失配重喂后旧 early 状态应清除");
    let live_counts = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let l = m.tabs[idx].live2.as_ref().unwrap().read(cx);
        (l.line_count(), l.char_count())
    });
    assert_eq!(
        (line_count, char_count),
        live_counts,
        "最终安装后行/字计数应与 live2 一致"
    );
    let _ = std::fs::remove_file(&p);
}

/// P2-6 补全：大 md pending 已手动取消（无 pending / 非 live）后，early 已装旧内容
/// 且与 EOF 源码长度失配；EOF 后右栏必须被受守卫重喂为源码全文，且源码只读解除。
#[gpui::test]
async fn large_md_canceled_pending_early_length_mismatch_refills_preview(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("canceled-pending-mismatch", "md");
    let content = large_md_review_content("cancel-mismatch-full", 50_000);
    let old_preview = large_md_review_content("cancel-mismatch-early", 2200);
    assert!(
        content.len() > 4 * 1024 * 1024 && old_preview.len() != content.len(),
        "夹具需超过首块+通道容量且两长度不同：full={} old={}",
        content.len(),
        old_preview.len()
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    let mut partial = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                t.live_open_pending.is_some()
                    && t.payload.loading_lock
                    && !t.payload.editor.read(cx).value().is_empty()
                    && t.payload.md_wy.is_some()
            })
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应在 pending + 首块 + md_wy 已建时取消 pending");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let (pending_off, live_edit_off, lock_off, readonly_off) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.payload.loading_lock,
            t.payload.editor.read(cx).is_readonly(),
        )
    });
    assert!(
        !pending_off && !live_edit_off && lock_off && readonly_off,
        "取消 pending 后无 pending/非 live，但 EOF 前仍应保持 loading 只读"
    );
    // 作废真实在途 early/prefix 装配，布置等价「early 已装旧内容（Done）且长度失配」。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.md_wy_invalidate_async(idx, cx);
            let wy = app.model.borrow().tabs[idx]
                .payload
                .md_wy
                .clone()
                .expect("md_wy 应已建");
            wy.update(cx, |w, _| w.set_source_text(&old_preview));
            {
                let mut m = app.model.borrow_mut();
                let t = &mut m.tabs[idx];
                t.payload.preview_on = true;
                t.payload.md_wy_install.early = Some(crate::app::MdWyEarly::Done);
                t.payload.md_wy_install.pending_full = None;
            }
            let _ = window;
        });
    });
    let mut done = false;
    for _ in 0..1200 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            a.open_finish_count >= 1
                && m.tabs.get(idx).is_some_and(|t| {
                    let ed = t.payload.editor.read(cx);
                    !t.payload.loading_lock
                        && !ed.is_readonly()
                        && ed.value() == content
                        && t.live_open_pending.is_none()
                        && !t.live_edit
                        && t.live2.is_none()
                        && t.payload.md_wy.as_ref().is_some_and(|w| {
                            let w = w.read(cx);
                            w.is_loaded() && !w.is_loading() && w.text() == content
                        })
                        && t.payload.md_wy_install.pending_full.is_none()
                })
        });
        if done {
            break;
        }
    }
    assert!(
        done,
        "pending 已取消 + early/EOF 长度失配：EOF 后右栏应重喂为全文且源码只读解除"
    );
    let (early_after, preview_on, finished) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.md_wy_install.early,
            t.payload.preview_on,
            a.open_finish_count,
        )
    });
    assert_eq!(early_after, None, "长度失配兜底重喂后不得残留旧 early 状态");
    assert!(preview_on, "右栏应保持开启并显示全文");
    assert_eq!(finished, 1, "EOF 收尾应只执行一次");
    let _ = std::fs::remove_file(&p);
}

/// P2（EOF 解锁到 pending live2 安装完成的空档）：隐藏源码保持只读，菜单/命令
/// `paste_normalized` 必须拒绝且源码/live2/统计不变；安装完成后正常可编辑。
#[gpui::test]
async fn large_md_eof_pending_install_window_blocks_root_paste_and_unlocks(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("eof-pending-paste", "md");
    let content = large_md_review_content("eof-paste", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    // 逐帧 tick 到「EOF 已收尾解锁 loading_lock，但 pending live2 尚未安装」窗口即停。
    let mut eof_window = false;
    for _ in 0..1200 {
        if !cx.cx.executor().tick() {
            break;
        }
        eof_window = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            a.open_finish_count >= 1
                && m.tabs.get(idx).is_some_and(|t| {
                    !t.payload.loading_lock
                        && t.live_open_pending.is_some()
                        && t.live2.as_ref().is_some_and(|l| !l.read(cx).is_loaded())
                        && t.payload.editor.read(cx).is_readonly()
                })
        });
        if eof_window {
            break;
        }
    }
    assert!(
        eof_window,
        "应停在 EOF 已解锁 loading_lock 但 pending live2 尚未安装完成的受控窗口"
    );
    let (
        source_before,
        version_before,
        line_before,
        char_before,
        dirty_before,
        pending_before,
        readonly_before,
        live_before,
    ) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value().to_string(),
            t.payload.edit_version,
            t.payload.line_count,
            t.payload.char_count,
            t.payload.dirty,
            t.live_open_pending.as_ref().map(|p| p.generation),
            t.payload.editor.read(cx).is_readonly(),
            t.live2.as_ref().map(|l| {
                let l = l.read(cx);
                (l.is_loaded(), l.is_editable(), l.text().to_string())
            }),
        )
    });
    assert_eq!(source_before, content, "EOF 应已完成源码全文换装");
    assert!(
        pending_before.is_some() && readonly_before,
        "窗口内应仍 pending 且源码只读"
    );
    assert!(
        matches!(&live_before, Some((false, false, _))),
        "窗口内 live2 应为未装只读空壳：{live_before:?}"
    );

    // 菜单/命令粘贴走 app 根 paste_normalized：pending 空档必须拒绝。
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "EOF_PASTE_BLOCKED".to_string(),
    ));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.paste_normalized(window, cx));
    });
    let (
        source_after,
        version_after,
        line_after,
        char_after,
        dirty_after,
        pending_after,
        live_after,
        status_ok_after,
    ) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value().to_string(),
            t.payload.edit_version,
            t.payload.line_count,
            t.payload.char_count,
            t.payload.dirty,
            t.live_open_pending.as_ref().map(|p| p.generation),
            t.live2.as_ref().map(|l| {
                let l = l.read(cx);
                (l.is_loaded(), l.is_editable(), l.text().to_string())
            }),
            m.status_ok,
        )
    });
    assert_eq!(
        source_after, source_before,
        "pending 安装窗口根粘贴不得写隐藏源码"
    );
    assert_eq!(
        version_after, version_before,
        "被拒粘贴不得推进 edit_version"
    );
    assert_eq!(
        (line_after, char_after),
        (line_before, char_before),
        "被拒粘贴不得改统计"
    );
    assert_eq!(dirty_after, dirty_before, "被拒粘贴不得置脏");
    assert_eq!(
        pending_after, pending_before,
        "被拒粘贴不得改变 pending 状态"
    );
    assert_eq!(live_after, live_before, "被拒粘贴不得改变 live2 空壳/内容");
    assert!(!status_ok_after, "根粘贴拒绝应置失败状态提示");

    // 继续泵到 live2 安装完成 → 默认 live 态（live_edit=true）隐藏源码保持只读，
    // live2 可编辑且内容=源码全文。
    let mut installed = false;
    for _ in 0..800 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
        installed = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(idx).is_some_and(|t| {
                let ed = t.payload.editor.read(cx);
                let live_ok = t.live2.as_ref().is_some_and(|l| {
                    let l = l.read(cx);
                    l.is_loaded() && l.is_editable() && l.text() == content
                });
                t.live_open_pending.is_none()
                    && t.live_edit
                    && live_ok
                    && ed.is_readonly()
                    && ed.value() == content
                    && t.payload.line_count == t.live2.as_ref().unwrap().read(cx).line_count()
                    && t.payload.char_count == t.live2.as_ref().unwrap().read(cx).char_count()
            })
        });
        if installed {
            break;
        }
    }
    assert!(
        installed,
        "pending live2 安装完成后应保持隐藏源码只读、live2 可编辑并落定全文/统计"
    );
    // 安装完成后恢复正常编辑：聚焦 live2 后真实 Ctrl+V 生效。
    cx.update(|window, cx| {
        let focus = app.read(cx).editor_focus_handle(cx);
        window.focus(&focus, cx);
    });
    let wh = cx.windows().first().copied().expect("窗口句柄");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("AFTER_INSTALL".to_string()));
    cx.dispatch_keystroke(wh, gpui::Keystroke::parse("ctrl-v").unwrap());
    for _ in 0..20 {
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
    let live_text_after = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs[idx]
            .live2
            .as_ref()
            .unwrap()
            .read(cx)
            .text()
            .to_string()
    });
    assert!(
        live_text_after.contains("AFTER_INSTALL") && live_text_after.len() > content.len(),
        "安装完成后 live2 应恢复可编辑（len={}）",
        live_text_after.len()
    );
    // 退出 live 路径：提交写回后源码只读解锁且写回内容不丢。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.preview_toggle_live_test(window, cx));
    });
    for _ in 0..20 {
        cx.run_until_parked();
        let _ = cx.cx.refresh();
        cx.run_until_parked();
    }
    let (live_edit_after, live2_after, source_readonly_after, source_text_after) =
        cx.update(|_, cx| {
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
    assert!(
        !live_edit_after && !live2_after,
        "退出 live 后应回到源码态（live_edit={live_edit_after}, live2={live2_after}）"
    );
    assert!(
        !source_readonly_after,
        "退出 live 后隐藏源码应解除只读、恢复可编辑"
    );
    assert!(
        source_text_after.contains("AFTER_INSTALL"),
        "退出 live 的写回应包含 live2 编辑内容（不丢）"
    );
    let _ = std::fs::remove_file(&p);
}

fn large_md_review_content(tag: &str, sections: usize) -> String {
    (0..sections)
            .map(|i| {
                format!(
                    "# 评审夹具 {tag} {i}\n\n这是第 {tag} 段正文 {i}，包含 *强调*、`行内代码` 与 [链接](https://x.y)。\n\n"
                )
            })
            .collect()
}

fn large_md_review_path(tag: &str, ext: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "gpui-review-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ))
}

/// 大 md pending 期 preview OFF：必须显式取消 pending/丢弃空壳回源码、EOF 不卡占位；
/// 之后 preview ON 能正常装配全文预览。
#[gpui::test]
async fn large_md_pending_preview_off_cancels_and_reenters_preview(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("pending-preview-off", "md");
    let content = large_md_review_content("off", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && !t.payload.editor.read(cx).value().is_empty()
                && t.payload.md_wy.is_some()
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应在 pending 且首块/md_wy 已建时切 preview OFF");
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let (preview_off, pending_off, live_edit_off, live_some_off, retired_off) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            (
                t.payload.preview_on,
                t.live_open_pending.is_some(),
                t.live_edit,
                t.live2.is_some(),
                m.retired_live2.len(),
            )
        });
    assert!(!preview_off, "toggle 后 preview_on 应为 false");
    assert!(!pending_off, "preview OFF 应立即取消 pending");
    assert!(!live_edit_off, "preview OFF 应退出 pending live");
    assert!(!live_some_off, "preview OFF 应丢弃未装 live2 空壳");
    assert_eq!(retired_off, 0, "abort pending 不得把空壳堆进 retired_live2");

    let mut source_full = false;
    for _ in 0..600 {
        cx.run_until_parked();
        source_full = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.status_ok
                && m.tabs.get(idx).is_some_and(|t| {
                    t.payload.editor.read(cx).value() == content && t.payload.loading_lock == false
                })
        });
        if source_full {
            break;
        }
    }
    assert!(source_full, "preview OFF 后 EOF 应完成源码全文落定");
    let (pending_end, live_edit_end, live_some_end, retired_end, finished) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.live2.is_some(),
            m.retired_live2.len(),
            a.open_finish_count,
        )
    });
    assert!(!pending_end, "EOF 后不得残留 pending 占位");
    assert!(!live_edit_end, "EOF 后不得自动重进 live");
    assert!(!live_some_end, "EOF 后不得重建 live2");
    assert_eq!(retired_end, 0, "EOF 后 retired_live2 仍应为空");
    assert!(finished >= 1, "EOF 应完成一次打开收尾");

    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let mut preview_ok = false;
    for _ in 0..600 {
        cx.run_until_parked();
        preview_ok = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let t = &m.tabs[idx];
            t.payload.preview_on
                && t.payload.md_wy.as_ref().is_some_and(|w| {
                    let w = w.read(cx);
                    w.is_loaded() && w.text() == content
                })
        });
        if preview_ok {
            break;
        }
    }
    assert!(
        preview_ok,
        "preview OFF 取消 pending 后，手动 preview ON 应能装配全文预览"
    );
    let pending_after_on = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[idx]
            .live_open_pending
            .is_some()
    });
    assert!(!pending_after_on, "preview ON 不得重新产生 pending 占位");
    let _ = std::fs::remove_file(&p);
}

/// 首块挂载前就失败（非法字节在首块前 Err）：按核心身份清理锁/pending/空壳，
/// 不得残留占位/锁/retired_live2。
#[gpui::test]
async fn large_md_pre_first_chunk_failure_clears_pending_and_lock(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("pre-first-chunk-fail", "md");
    std::fs::write(&p, vec![0xFF; 200_000]).unwrap();
    let tabs_before = cx.update(|_, cx| app.read(cx).model.borrow().tabs.len());
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut failed = false;
    for _ in 0..200 {
        cx.run_until_parked();
        failed = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            !m.status_ok && !a.notifications.is_empty()
        });
        if failed {
            break;
        }
    }
    assert!(failed, "首块前非法字节应进入失败态并弹通知");
    let (
        tabs_after,
        file_path_none,
        loading_lock,
        pending,
        live_edit,
        live2_some,
        retired,
        editor_empty,
        editor_readonly,
    ) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let i = m.tabs.len().saturating_sub(1);
        let t = &m.tabs[i];
        (
            m.tabs.len(),
            t.payload.file_path.is_none(),
            t.payload.loading_lock,
            t.live_open_pending.is_some(),
            t.live_edit,
            t.live2.is_some(),
            m.retired_live2.len(),
            t.payload.editor.read(cx).value().is_empty(),
            t.payload.editor.read(cx).is_readonly(),
        )
    });
    assert_eq!(tabs_after, tabs_before + 1, "大文件失败仍保留空 tab");
    assert!(file_path_none, "首块前失败 file_path 应仍为 None");
    assert!(!loading_lock, "失败必须清 loading_lock");
    assert!(!pending, "失败必须清 pending");
    assert!(!live_edit, "失败必须退回源码态");
    assert!(!live2_some, "失败必须丢弃未装 live2 空壳");
    assert_eq!(retired, 0, "失败不得堆积 retired_live2");
    assert!(editor_empty, "首块前失败编辑区应为空");
    assert!(!editor_readonly, "失败取消 pending 后源码只读位必须解除");
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        cx.debug_bounds("live-open-pending-label").is_none(),
        "失败终态不得渲染 pending 占位标签"
    );
    let _ = std::fs::remove_file(&p);
}

/// pending 期关闭/保存阅读进度：不得把存档 N 覆盖成 prefix/0。
#[gpui::test]
async fn large_md_pending_reading_progress_not_overwritten_on_close(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("pending-progress", "md");
    let content = large_md_review_content("rp", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值"
    );
    std::fs::write(&p, &content).unwrap();
    let key = session_store::reading_progress::normalize_key(&p);
    let saved_n = 12_000usize;
    cx.update(|_, _cx| {
        let a = app.read(_cx);
        let mut m = a.model.borrow_mut();
        m.restore_reading_progress = true;
        m.session_restoring = false;
        m.reading_progress
            .insert(key.clone(), ReadingProgress::Markdown { top_line: saved_n });
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut pending_with_wy = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        pending_with_wy = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && !t.payload.editor.read(cx).value().is_empty()
                && t.payload
                    .md_wy
                    .as_ref()
                    .is_some_and(|w| w.read(cx).is_loaded())
        });
        if pending_with_wy {
            break;
        }
    }
    assert!(
        pending_with_wy,
        "应能在 pending + md_wy 已装时验证阅读进度保护"
    );
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(idx, window, cx));
    });
    let after_close = cx.update(|_, _cx| {
        app.read(_cx)
            .model
            .borrow()
            .reading_progress
            .get(&key)
            .cloned()
    });
    assert_eq!(
        after_close,
        Some(ReadingProgress::Markdown { top_line: saved_n }),
        "pending 关闭保存不得用 prefix/0 覆盖已存进度 N"
    );
    for _ in 0..120 {
        cx.run_until_parked();
    }
    let after_callbacks = cx.update(|_, _cx| {
        app.read(_cx)
            .model
            .borrow()
            .reading_progress
            .get(&key)
            .cloned()
    });
    assert_eq!(
        after_callbacks,
        Some(ReadingProgress::Markdown { top_line: saved_n }),
        "关闭后的迟到回调不得改写阅读进度"
    );
    let _ = std::fs::remove_file(&p);
}

/// pending 取消（live OFF / preview OFF）后、EOF 渐进加载完成前：`loading_lock`
/// 仍为 true，当前可见面只是 prefix；此时保存/关闭不得把存档 N 覆盖成 0。
async fn assert_large_md_canceled_pending_keeps_progress(
    cx: &mut TestAppContext,
    tag: &str,
    cancel_live: bool,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path(tag, "md");
    // > 首块(256KB) + 通道容量(4)×1MB：生产端在送满有界通道后必然让出，测试
    // 才能确定性截获「首块已挂 + loading_lock=true 且 EOF 尚未到」窗口。
    let content = large_md_review_content("rp-cancel", 42_000);
    assert!(
        content.len() > 5 * 1024 * 1024,
        "测试 md 应超过首块 + 4 个后续块（通道背压）阈值，实际 {} B",
        content.len()
    );
    std::fs::write(&p, &content).unwrap();
    let key = session_store::reading_progress::normalize_key(&p);
    let saved_n = 12_000usize;
    cx.update(|_, _cx| {
        let a = app.read(_cx);
        let mut m = a.model.borrow_mut();
        m.restore_reading_progress = true;
        m.session_restoring = false;
        m.reading_progress
            .insert(key.clone(), ReadingProgress::Markdown { top_line: saved_n });
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && t.payload.loading_lock
                && !t.payload.editor.read(cx).value().is_empty()
        });
        if partial {
            break;
        }
    }
    assert!(
        partial,
        "应在 pending 首块已挂载且仍在加载时取消 live/preview"
    );
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            if cancel_live {
                app.toggle_live_test(window, cx);
            } else {
                app.toggle_preview_for_tab(idx, window, cx);
            }
        });
    });
    let (pending_after, live_edit_after, loading_lock_after) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.live_open_pending.is_some(),
            t.live_edit,
            t.payload.loading_lock,
        )
    });
    assert!(!pending_after, "取消后 pending 应已清");
    assert!(!live_edit_after, "取消后应退出 live_edit");
    assert!(
        loading_lock_after,
        "EOF 前取消 pending 不应提前清 loading_lock"
    );
    let pos = cx.update(|_, cx| app.read(cx).model.borrow().tab_reading_position(idx, &*cx));
    assert_eq!(pos, None, "渐进加载未完成时不得产出可落盘位置");
    // 退出兜底全量保存（防抖/退出共用 save_reading_progress 路径）。
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            let host: &dyn shell_core::AppHost = &*app;
            app.model.borrow_mut().save_all_reading_progress(host, cx);
        });
    });
    let after_save_all = cx.update(|_, _cx| {
        app.read(_cx)
            .model
            .borrow()
            .reading_progress
            .get(&key)
            .cloned()
    });
    assert_eq!(
        after_save_all,
        Some(ReadingProgress::Markdown { top_line: saved_n }),
        "取消 pending 后、EOF 前全量保存不得把存档 N 覆盖成 0"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(idx, window, cx));
    });
    let after_close = cx.update(|_, _cx| {
        app.read(_cx)
            .model
            .borrow()
            .reading_progress
            .get(&key)
            .cloned()
    });
    assert_eq!(
        after_close,
        Some(ReadingProgress::Markdown { top_line: saved_n }),
        "取消 pending 后、EOF 前关闭 tab 不得把存档 N 覆盖成 0"
    );
    for _ in 0..120 {
        cx.run_until_parked();
    }
    let after_callbacks = cx.update(|_, _cx| {
        app.read(_cx)
            .model
            .borrow()
            .reading_progress
            .get(&key)
            .cloned()
    });
    assert_eq!(
        after_callbacks,
        Some(ReadingProgress::Markdown { top_line: saved_n }),
        "关闭后的迟到回调不得改写阅读进度"
    );
    let _ = std::fs::remove_file(&p);
}

/// pending 期 live OFF 取消 + EOF 前保存/关闭：存档 N 不被写 0。
#[gpui::test]
async fn large_md_canceled_live_off_progress_preserved(cx: &mut TestAppContext) {
    assert_large_md_canceled_pending_keeps_progress(cx, "progress-live-off", true).await;
}

/// pending 期 preview OFF 取消 + EOF 前保存/关闭：存档 N 不被写 0。
#[gpui::test]
async fn large_md_canceled_preview_off_progress_preserved(cx: &mut TestAppContext) {
    assert_large_md_canceled_pending_keeps_progress(cx, "progress-preview-off", false).await;
}

/// 手动 toggle ON 大 md（无 pending）的后台装配回调：在完成前关闭前序 tab/重排，
/// 仍须按 live2 实体定位并完成安装（复用右栏 md_wy 与 open_from_rope 两分支）。
async fn assert_large_md_manual_toggle_survives_reorder(
    cx: &mut TestAppContext,
    tag: &str,
    keep_md_wy: bool,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let a = large_md_review_path(&format!("{tag}-a"), "txt");
    let b = large_md_review_path(&format!("{tag}-b"), "txt");
    let c = large_md_review_path(&format!("{tag}-md"), "md");
    std::fs::write(&a, "A\n").unwrap();
    std::fs::write(&b, "B\n").unwrap();
    let content = large_md_review_content(tag, 4800);
    assert!(
        content.len() >= 512 * 1024,
        "手动 toggle 后台装配测试需 ≥512KB，实际 {}",
        content.len()
    );
    std::fs::write(&c, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(a.to_str().unwrap(), window, cx));
        app.update(cx, |app, cx| app.open_file(b.to_str().unwrap(), window, cx));
    });
    for _ in 0..4 {
        cx.run_until_parked();
    }
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(c.to_str().unwrap(), window, cx));
    });
    let mut ready = false;
    for _ in 0..600 {
        cx.run_until_parked();
        ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs
                .iter()
                .find(|t| t.payload.file_path.as_deref() == Some(c.as_path()))
                .is_some_and(|t| {
                    t.payload.editor.read(cx).value() == content
                        && t.live_open_pending.is_none()
                        && t.live2.as_ref().is_some_and(|l| {
                            let l = l.read(cx);
                            l.is_loaded() && l.text() == content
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
    assert!(ready, "大 md 应完成打开且 live2/md_wy 均就绪");
    let target_editor_id = cx.update(|_, cx| {
        let a = app.read(cx);
        a.model
            .borrow()
            .tabs
            .iter()
            .find(|t| t.payload.file_path.as_deref() == Some(c.as_path()))
            .map(|t| t.payload.editor.entity_id())
            .expect("目标 md tab 应存在")
    });
    // 切回源码态（无 pending）。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    let target_idx = cx.update(|_, cx| {
        app.read(cx)
            .model
            .borrow()
            .tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == target_editor_id)
            .expect("切回源码态后目标 tab 应存在")
    });
    if !keep_md_wy {
        // preview OFF 清空右栏 md_wy → 手动 ON 必走 `open_from_rope` 异步分支。
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.toggle_preview_for_tab(target_idx, window, cx)
            });
        });
        let md_gone = cx.update(|_, cx| {
            app.read(cx).model.borrow().tabs[target_idx]
                .payload
                .md_wy
                .is_none()
        });
        assert!(
            md_gone,
            "preview OFF 后 md_wy 应清除以覆盖 open_from_rope 分支"
        );
    }
    // 手动 ON（无 pending）：立刻关闭前序 tab 并重排，再泵后台完成。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_live_test(window, cx));
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.remove_tab(0, window, cx);
        });
    });
    let moved_from = cx.update(|_, cx| {
        let a = app.read(cx);
        a.model
            .borrow()
            .tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == target_editor_id)
            .expect("关闭前序 tab 后目标 tab 应存在")
    });
    assert_ne!(moved_from, 0, "关闭前序 tab 后目标应不在首位以验证重排");
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.reorder_tab(moved_from, 0, cx));
    });
    let mut installed = false;
    for _ in 0..600 {
        cx.run_until_parked();
        installed = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs
                .iter()
                .position(|t| t.payload.editor.entity_id() == target_editor_id)
                == Some(0)
                && m.tabs[0].live2.as_ref().is_some_and(|l| {
                    let l = l.read(cx);
                    let t = &m.tabs[0];
                    l.is_loaded()
                        && l.text() == content
                        && t.payload.line_count == l.line_count()
                        && t.payload.char_count == l.char_count()
                })
        });
        if installed {
            break;
        }
    }
    assert!(
        installed,
        "手动 toggle ON 大 md 在关闭前序/重排后仍应完成 live2 安装并更新统计"
    );
    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
    let _ = std::fs::remove_file(&c);
}

/// 手动 toggle ON 复用右栏 md_wy 分支：后台完成前关闭前序/重排仍完成安装。
#[gpui::test]
async fn large_md_manual_toggle_reuse_survives_reorder(cx: &mut TestAppContext) {
    assert_large_md_manual_toggle_survives_reorder(cx, "manual-reuse", true).await;
}

/// 手动 toggle ON `open_from_rope` 分支：后台完成前关闭前序/重排仍完成安装。
#[gpui::test]
async fn large_md_manual_toggle_async_load_survives_reorder(cx: &mut TestAppContext) {
    assert_large_md_manual_toggle_survives_reorder(cx, "manual-async", false).await;
}

/// 最终安装成功：原先聚焦 pending 只读 md_wy 的焦点应归还 live2，随后 Paste 生效。
#[gpui::test]
async fn large_md_pending_install_restores_focus_to_live2(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("pending-focus-live", "md");
    let content = large_md_review_content("focus", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值"
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut md_wy_ready = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        md_wy_ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && t.payload
                    .md_wy
                    .as_ref()
                    .is_some_and(|w| w.read(cx).is_loaded())
        });
        if md_wy_ready {
            break;
        }
    }
    assert!(md_wy_ready, "应在 pending 且 md_wy 已装时聚焦 md_wy");
    cx.update(|window, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().active_tab;
        let wy = a.model.borrow().tabs[i]
            .payload
            .md_wy
            .clone()
            .expect("pending md_wy 预览应存在");
        let fh = gpui::Focusable::focus_handle(wy.read(cx), cx);
        window.focus(&fh, cx);
    });
    let mut installed = false;
    for _ in 0..2000 {
        let _ = cx.cx.executor().tick();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        installed = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_none()
                && t.live2.as_ref().is_some_and(|l| l.read(cx).is_loaded())
        });
        if installed {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            break;
        }
    }
    assert!(installed, "pending live2 最终安装超时");
    let (live, focused_ok) = cx.update(|window, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().active_tab;
        let live = a.model.borrow().tabs[i]
            .live2
            .clone()
            .expect("最终 live2 应存在");
        let fh = gpui::Focusable::focus_handle(live.read(cx), cx);
        (live, window.focused(cx).as_ref() == Some(&fh))
    });
    assert!(focused_ok, "安装完成后应把 pending md_wy 焦点归还 live2");
    let wh = cx.windows().first().copied().expect("窗口句柄");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("焦点恢复粘贴".to_string()));
    cx.dispatch_keystroke(wh, gpui::Keystroke::parse("ctrl-v").unwrap());
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let live_text = cx.update(|_, cx| live.read(cx).text().to_string());
    assert!(
        live_text.contains("焦点恢复粘贴") && live_text.len() > content.len(),
        "焦点归还后 Paste 应真正落入 live2（len={}）",
        live_text.len()
    );
    let _ = std::fs::remove_file(&p);
}

/// 用户已把焦点移到其它独立面（其它 tab 编辑区）时，最终安装不得抢焦点。
#[gpui::test]
async fn large_md_pending_install_does_not_steal_other_tab_focus(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let other = large_md_review_path("other-focus", "txt");
    std::fs::write(&other, "其它 tab 内容\n").unwrap();
    let p = large_md_review_path("pending-focus-other", "md");
    let content = large_md_review_content("other", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值"
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_file(other.to_str().unwrap(), window, cx)
        });
    });
    for _ in 0..4 {
        cx.run_until_parked();
    }
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut pending_md = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        pending_md = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && t.payload
                    .md_wy
                    .as_ref()
                    .is_some_and(|w| w.read(cx).is_loaded())
        });
        if pending_md {
            break;
        }
    }
    assert!(pending_md, "应在 pending 且 md_wy 已装时聚焦其它 tab");
    let other_fh = cx.update(|window, cx| {
        let other_editor = {
            let a = app.read(cx);
            let m = a.model.borrow();
            let other_tab = m
                .tabs
                .iter()
                .find(|t| t.payload.file_path.as_deref() == Some(other.as_path()))
                .expect("其它文本 tab 应存在");
            other_tab.payload.editor.clone()
        };
        let fh = gpui::Focusable::focus_handle(other_editor.read(cx), cx);
        window.focus(&fh, cx);
        fh
    });
    let mut installed = false;
    for _ in 0..2000 {
        let _ = cx.cx.executor().tick();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        installed = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_none()
                && t.live2.as_ref().is_some_and(|l| l.read(cx).is_loaded())
        });
        if installed {
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            break;
        }
    }
    assert!(installed, "pending live2 最终安装超时");
    let focused_other = cx.update(|window, cx| window.focused(cx).as_ref() == Some(&other_fh));
    assert!(focused_other, "最终安装不得抢走用户已移到其它 tab 的焦点");
    let _ = std::fs::remove_file(&other);
    let _ = std::fs::remove_file(&p);
}

/// pending 期 preview OFF（失败/取消路径）：焦点归还原源码编辑区，且不堆积 retired_live2。
#[gpui::test]
async fn large_md_pending_abort_restores_focus_and_drops_empty_shell(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("pending-abort-focus", "md");
    let content = large_md_review_content("abort", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值"
    );
    std::fs::write(&p, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut md_wy_ready = false;
    for _ in 0..800 {
        if !cx.cx.executor().tick() {
            break;
        }
        md_wy_ready = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some()
                && t.payload
                    .md_wy
                    .as_ref()
                    .is_some_and(|w| w.read(cx).is_loaded())
        });
        if md_wy_ready {
            break;
        }
    }
    assert!(md_wy_ready, "应在 pending 且 md_wy 已装时聚焦 md_wy");
    let idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        let a = app.read(cx);
        let wy = a.model.borrow().tabs[idx]
            .payload
            .md_wy
            .clone()
            .expect("pending md_wy 预览应存在");
        let fh = gpui::Focusable::focus_handle(wy.read(cx), cx);
        window.focus(&fh, cx);
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.toggle_preview_for_tab(idx, window, cx));
    });
    let retired_after_abort = cx.update(|_, _cx| app.read(_cx).retired_live2_len());
    assert_eq!(
        retired_after_abort, 0,
        "abort pending 不得把未装空壳推入 retired_live2 堆积"
    );
    cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let (focused_source, source_ed, pending, live2_none) = cx.update(|window, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        let ed = t.payload.editor.clone();
        let fh = gpui::Focusable::focus_handle(ed.read(cx), cx);
        (
            window.focused(cx).as_ref() == Some(&fh),
            ed,
            t.live_open_pending.is_some(),
            t.live2.is_none(),
        )
    });
    assert!(
        pending == false && live2_none,
        "abort 后应回源码态且无 pending/live2"
    );
    assert!(
        focused_source,
        "abort 后应把 pending md_wy 焦点归还原源码编辑区"
    );
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        "失败回源码粘贴".to_string(),
    ));
    cx.dispatch_action(Paste);
    for _ in 0..10 {
        cx.run_until_parked();
    }
    let source_text = cx.update(|_, cx| source_ed.read(cx).value().to_string());
    assert!(
        source_text.contains("失败回源码粘贴"),
        "焦点归还原源码后 Paste 应生效"
    );
    let _ = std::fs::remove_file(&p);
}

/// pending 期间关闭前序 tab + 重排当前 tab：最终安装/回调仍按实体定位并完成全文落定。
#[gpui::test]
async fn large_md_pending_survives_close_previous_and_reorder(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let a = large_md_review_path("close-before-a", "txt");
    let b = large_md_review_path("close-before-b", "txt");
    let c = large_md_review_path("close-before-md", "md");
    std::fs::write(&a, "A\n").unwrap();
    std::fs::write(&b, "B\n").unwrap();
    let content = large_md_review_content("reorder", 4800);
    assert!(
        content.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize,
        "测试 md 应超过后台打开阈值"
    );
    std::fs::write(&c, &content).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(a.to_str().unwrap(), window, cx));
        app.update(cx, |app, cx| app.open_file(b.to_str().unwrap(), window, cx));
    });
    for _ in 0..4 {
        cx.run_until_parked();
    }
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(c.to_str().unwrap(), window, cx));
    });
    let target_editor_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let i = a.model.borrow().active_tab;
        a.model.borrow().tabs[i].payload.editor.entity_id()
    });
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some() && !t.payload.editor.read(cx).value().is_empty()
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应在 pending 首块已挂载时关闭前序 tab/重排");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.remove_tab(0, window, cx);
        });
    });
    let cur_idx = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == target_editor_id)
            .expect("关闭前序 tab 后原编辑器实体仍应在")
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.reorder_tab(cur_idx, 0, cx));
    });
    let moved_idx = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        m.tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == target_editor_id)
            .expect("重排后原编辑器实体仍应在")
    });
    assert_eq!(moved_idx, 0, "目标 tab 应已重排到首位");
    let mut done = false;
    for _ in 0..600 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs.get(moved_idx).is_some_and(|t| {
                t.payload.editor.entity_id() == target_editor_id
                    && t.live_open_pending.is_none()
                    && t.payload.editor.read(cx).value() == content
                    && t.live2.as_ref().is_some_and(|l| {
                        let l = l.read(cx);
                        l.is_loaded() && l.is_editable() && l.text() == content
                    })
            })
        });
        if done {
            break;
        }
    }
    assert!(
        done,
        "pending 期间关闭前序 tab/重排后仍应按实体完成最终安装"
    );
    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
    let _ = std::fs::remove_file(&c);
}

/// 同路径快速关闭重开：旧打开的 EOF 回调不得换装/计数新 tab，新内容必须完整落地。
#[gpui::test]
async fn large_md_rapid_reopen_same_path_old_eof_is_ignored(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("rapid-reopen", "md");
    let content_a = large_md_review_content("reopenA", 4800);
    let content_b = large_md_review_content("reopenB", 7000);
    assert!(
        content_a.len() > config::limits::OPEN_ASYNC_MIN_BYTES as usize
            && content_b.len() > content_a.len(),
        "两版内容都应超过后台阈值且长度不同"
    );
    std::fs::write(&p, &content_a).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut partial = false;
    for _ in 0..600 {
        if !cx.cx.executor().tick() {
            break;
        }
        partial = cx.update(|_, cx| {
            let a = app.read(cx);
            let i = a.model.borrow().active_tab;
            let t = &a.model.borrow().tabs[i];
            t.live_open_pending.is_some() && !t.payload.editor.read(cx).value().is_empty()
        });
        if partial {
            break;
        }
    }
    assert!(partial, "应在首块挂载后立即关闭并同路径重开");
    let old_idx = cx.update(|_, cx| app.read(cx).model.borrow().active_tab);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(old_idx, window, cx));
    });
    std::fs::write(&p, &content_b).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    let mut done = false;
    for _ in 0..800 {
        cx.run_until_parked();
        done = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let i = m.tabs.len().saturating_sub(1);
            m.tabs.get(i).is_some_and(|t| {
                t.live_open_pending.is_none()
                    && t.payload.editor.read(cx).value() == content_b
                    && t.live2.as_ref().is_some_and(|l| {
                        let l = l.read(cx);
                        l.is_loaded() && l.text() == content_b
                    })
            })
        });
        if done {
            break;
        }
    }
    assert!(done, "同路径重开后新内容应完整落地且无 pending");
    let (tabs, no_old_content) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let i = m.tabs.len().saturating_sub(1);
        let t = &m.tabs[i];
        (
            m.tabs.len(),
            t.payload.editor.read(cx).value() != content_a
                && t.live2
                    .as_ref()
                    .is_some_and(|l| l.read(cx).text() != content_a),
        )
    });
    assert_eq!(tabs, 2, "关闭旧 tab 后重开应只有初始 tab + 新 tab");
    assert!(no_old_content, "新 tab 不得被旧打开的 A 内容换装");
    let _ = std::fs::remove_file(&p);
}

/// `finish_file_text` 入口代次守卫：即使同路径与 resume_version 都匹配，陈旧打开
/// 代次也必须在任何换装/早退清理之前整段丢弃。
#[gpui::test]
async fn finish_file_text_stale_generation_is_ignored(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let p = large_md_review_path("stale-finish", "md");
    std::fs::write(&p, "# 新内容\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (idx, current_gen, finish_before, lock_before) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let i = m.active_tab;
        let t = &m.tabs[i];
        (
            i,
            t.progressive_open_gen,
            a.open_finish_count,
            t.payload.loading_lock,
        )
    });
    let stale_gen = shell_core::next_live_open_gen();
    assert_ne!(
        stale_gen, current_gen,
        "新取代次号应不同于当前 tab 打开代次"
    );
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.finish_file_text(
                idx,
                p.as_path(),
                Some(ropey::Rope::from("STALE_OLD_EOF")),
                14,
                editor::buffer::LineWidthHistogram::new(),
                None,
                None,
                Some(0),
                stale_gen,
                None,
                window,
                cx,
            );
        });
    });
    let (editor_text, finish_after, lock_after) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx];
        (
            t.payload.editor.read(cx).value().to_string(),
            a.open_finish_count,
            t.payload.loading_lock,
        )
    });
    assert_eq!(
        editor_text, "# 新内容\n",
        "陈旧 finish 不得换装当前 tab 内容"
    );
    assert_eq!(
        finish_after, finish_before,
        "陈旧 finish 不得累加打开收尾计数"
    );
    assert_eq!(lock_after, lock_before, "陈旧 finish 不得改动当前锁状态");
    let _ = std::fs::remove_file(&p);
}

/// batch4D1：EPUB 异步解析成功回调按「发起时编辑器实体身份」定位占位 tab——
/// 占位被关闭、同下标新建未命名 tab 并输入文本后，解析完成不得覆盖新 tab。
#[gpui::test]
async fn epub_async_success_after_placeholder_closed_keeps_new_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let edit_epub =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/测试epub.epub");
    assert!(edit_epub.exists(), "测试 EPUB 应存在（target/测试epub.epub）");
    crate::app::file_ops::EPUB_ASYNC_RESOLVED.store(0, std::sync::atomic::Ordering::Relaxed);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(edit_epub.to_str().unwrap(), window, cx));
    });
    let placeholder_id = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[1].payload.editor.entity_id()
    });
    // 尚未泵异步解析即关闭占位（tabs=[tab0, 占位1] → [tab0]），再新建未命名 tab。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(1, window, cx));
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.new_tab(window, cx));
    });
    let new_tab_id = cx.update(|_, cx| {
        let ed = {
            let a = app.read(cx);
            let m = a.model.borrow();
            assert_eq!(m.tabs.len(), 2, "关闭占位+新建后应 2 tab");
            m.tabs[1].payload.editor.clone()
        };
        ed.update(cx, |ed, cx| ed.insert_text("保留文本", cx));
        ed.entity_id()
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    // 泵到后台解析完成回主线程（目标占位已关 → 回调 no-op，不依赖状态文案，用探针判完成）。
    let mut finished = false;
    for _ in 0..2000 {
        cx.run_until_parked();
        finished = crate::app::file_ops::EPUB_ASYNC_RESOLVED
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0;
        if finished {
            break;
        }
    }
    assert!(finished, "EPUB 后台解析完成回调应已执行");
    let (n, text, path, epub_imgs, new_id_alive, placeholder_alive) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = m.tabs.get(1).map(|t| &t.payload);
        (
            m.tabs.len(),
            t.map(|p| p.editor.read(cx).value().to_string())
                .unwrap_or_default(),
            t.and_then(|p| p.file_path.clone()),
            t.map(|p| p.epub_images.len()).unwrap_or(0),
            m.tabs
                .iter()
                .any(|t| t.payload.editor.entity_id() == new_tab_id),
            m.tabs
                .iter()
                .any(|t| t.payload.editor.entity_id() == placeholder_id),
        )
    });
    assert_eq!(n, 2, "成功回调不得误删/误增 tab");
    assert!(new_id_alive, "新建未命名 tab 应保留");
    assert!(!placeholder_alive, "占位 tab 应已关闭");
    assert_eq!(
        text, "保留文本",
        "新未命名 tab 内容必须保留（不得被 EPUB 结果覆盖）"
    );
    assert_eq!(path, None, "新 tab 不应被改成 EPUB 路径");
    assert_eq!(epub_imgs, 0, "新 tab 不应被装上 EPUB 图片表");
}

/// batch4D1：EPUB 异步解析失败回调按实体身份定位占位——占位关闭+新 tab 顶替旧下标后，
/// 失败清理不得删除新 tab。
#[gpui::test]
async fn epub_async_failure_after_placeholder_closed_keeps_new_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-epub-bad-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.epub");
    std::fs::write(&bad, b"not an epub").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(bad.to_str().unwrap(), window, cx));
    });
    // 关闭占位（idx=1）→ 新建未命名 tab 并输入文本。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(1, window, cx));
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.new_tab(window, cx));
    });
    let new_tab_id = cx.update(|_, cx| {
        let ed = {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.tabs[1].payload.editor.clone()
        };
        ed.update(cx, |ed, cx| ed.insert_text("失败保留", cx));
        ed.entity_id()
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let mut finished = false;
    for _ in 0..2000 {
        cx.run_until_parked();
        finished = cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            m.status.starts_with("打开失败")
        });
        if finished {
            break;
        }
    }
    assert!(finished, "坏 EPUB 后台解析应回传打开失败");
    let (n, text, path, new_id_alive, status_ok) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = m.tabs.get(1).map(|t| &t.payload);
        (
            m.tabs.len(),
            t.map(|p| p.editor.read(cx).value().to_string())
                .unwrap_or_default(),
            t.and_then(|p| p.file_path.clone()),
            m.tabs
                .iter()
                .any(|t| t.payload.editor.entity_id() == new_tab_id),
            m.status_ok,
        )
    });
    assert!(!status_ok, "失败分支应置失败状态");
    assert_eq!(n, 2, "失败清理不得删除顶替旧下标的新 tab");
    assert!(new_id_alive, "新未命名 tab 应保留");
    assert_eq!(text, "失败保留", "新 tab 内容必须保留");
    assert_eq!(path, None, "新 tab 不应被改成 EPUB 路径");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：EPUB 异步解析期间拖拽重排 → 成功回调按实体身份找到原占位 tab 的新下标
/// 并装载，绝不按旧下标覆盖移位后的别的 tab。
#[gpui::test]
async fn epub_async_success_after_reorder_updates_original_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let epub =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/测试epub.epub");
    assert!(epub.exists(), "测试 EPUB 应存在（target/测试epub.epub）");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(epub.to_str().unwrap(), window, cx));
    });
    let placeholder_id = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[1].payload.editor.entity_id()
    });
    // 重排：占位（idx1）移到 0 → [占位, tab0]。
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.reorder_tab(1, 0, cx));
    });
    let mut finished = false;
    for _ in 0..2000 {
        cx.run_until_parked();
        finished = cx.update(|_, cx| {
            let a = app.read(cx);
            a.model.borrow().status.starts_with("已打开 EPUB")
        });
        if finished {
            break;
        }
    }
    assert!(finished, "EPUB 后台解析成功应回传");
    let (target_idx, target_path, target_imgs, other_path, other_imgs) =
        cx.update(|_, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let target_idx = m
                .tabs
                .iter()
                .position(|t| t.payload.editor.entity_id() == placeholder_id);
            let target = target_idx.map(|i| &m.tabs[i].payload);
            let other = m.tabs.iter().find(|t| t.payload.editor.entity_id() != placeholder_id);
            (
                target_idx,
                target.and_then(|p| p.file_path.clone()),
                target.map(|p| p.epub_images.len()).unwrap_or(0),
                other.and_then(|t| t.payload.file_path.clone()),
                other.map(|t| t.payload.epub_images.len()).unwrap_or(0),
            )
        });
    assert_eq!(target_idx, Some(0), "原占位 tab 应按身份落在重排后的下标 0");
    assert_eq!(
        target_path.as_deref(),
        Some(epub.as_path()),
        "重排后成功回调仍应更新原占位 tab 的路径"
    );
    assert!(target_imgs > 0, "原占位 tab 应装上 EPUB 图片表");
    assert_eq!(other_path, None, "移位后的另一 tab 不得被写入 EPUB 路径");
    assert_eq!(other_imgs, 0, "移位后的另一 tab 不得被装载 EPUB");
}

/// batch4D1：另存为对话框挂起期间编辑文本 → 返回后按实体重定位并写入**最新**有效
/// 文本；因版本已变，不得误清 dirty。
#[gpui::test]
async fn save_tab_as_dialog_edit_writes_latest_and_keeps_dirty(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-save-as-edit-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("doc.txt");
    std::fs::write(&p, "初始内容\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let idx = cx.update(|_w, cx| app.read(cx).model.borrow().active_tab);
    let (file_name, target) = cx.update(|_, cx| {
        app.read(cx)
            .save_tab_as_target(idx, cx)
            .expect("有效 tab 应可生成另存为目标快照")
    });
    assert!(file_name.contains("doc.txt"), "默认文件名应来自当前文档，实际={file_name}");
    // 模拟原生对话框挂起期间用户继续编辑：版本推进 + dirty 置真。
    let latest = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[idx].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("新增", cx));
        ed.read(cx).value().to_string()
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let (dirty_before_return, version_now) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        (m.tabs[idx].payload.dirty, a.tab_content_version(idx, cx))
    });
    assert!(dirty_before_return, "挂起期间编辑应置 dirty");
    assert_ne!(version_now, target.version, "编辑应推进内容版本");
    // 对话框返回选定新路径 → 落地核心写盘。
    let out = dir.join("out.txt");
    let saved = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.finish_save_tab_as(target, &out, cx)
        })
    });
    assert!(saved, "按身份重定位后保存应成功");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        latest,
        "写盘必须使用对话框挂起期间的最新有效文本（不得写旧快照）"
    );
    let (path_after, dirty_after, text_after) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = &m.tabs[idx].payload;
        (
            t.file_path.clone(),
            t.dirty,
            t.editor.read(cx).value().to_string(),
        )
    });
    assert_eq!(path_after.as_deref(), Some(out.as_path()), "原 tab 路径应更新为新路径");
    assert!(dirty_after, "挂起期间被编辑 → 版本已变，不得误清 dirty");
    assert_eq!(text_after, latest, "tab 内容应保持最新文本");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：另存为对话框挂起期间 tab 重排 → 返回后按实体重定位，把内容/路径写回
/// 原 tab（不按旧下标写到移位后的另一 tab）。
#[gpui::test]
async fn save_tab_as_dialog_reorder_writes_original_tab(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-save-as-reorder-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("doc.txt");
    std::fs::write(&p, "原正文\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let other_id = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[0].payload.editor.entity_id()
    });
    let target_id = cx.update(|_, cx| {
        app.read(cx).model.borrow().tabs[1].payload.editor.entity_id()
    });
    let (_, target) = cx.update(|_, cx| {
        app.read(cx).save_tab_as_target(1, cx).unwrap()
    });
    // 挂起期间重排：目标 tab 1 → 0（[目标, 原 tab0]）。
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.reorder_tab(1, 0, cx));
    });
    let out = dir.join("out.txt");
    let saved = cx.update(|window, cx| {
        app.update(cx, |app, cx| app.finish_save_tab_as(target, &out, cx))
    });
    assert!(saved, "重排后仍应按实体写回原 tab");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "原正文\n",
        "写盘内容应为原 tab 的有效文本"
    );
    let (target_idx, target_path, other_path, other_text) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let target_idx = m
            .tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == target_id);
        let other = m
            .tabs
            .iter()
            .find(|t| t.payload.editor.entity_id() == other_id)
            .map(|t| &t.payload);
        (
            target_idx,
            target_idx.and_then(|i| m.tabs[i].payload.file_path.clone()),
            other.and_then(|p| p.file_path.clone()),
            other.map(|p| p.editor.read(cx).value().to_string()),
        )
    });
    assert_eq!(target_idx, Some(0), "目标 tab 重排后应在下标 0");
    assert_eq!(target_path.as_deref(), Some(out.as_path()), "路径应写到原目标 tab");
    assert_eq!(other_path, None, "移位后的另一 tab 不得被写入路径");
    assert_eq!(other_text.as_deref(), Some(""), "另一 tab 内容不得被改动");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：另存为对话框挂起期间原 tab 被关闭并由新建未命名 tab 顶替旧下标 →
/// 返回后身份不在应安全中止，不写盘、不改新 tab。
#[gpui::test]
async fn save_tab_as_dialog_closed_target_aborts_without_writing(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-save-as-closed-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("doc.txt");
    std::fs::write(&p, "原正文\n").unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.open_file(p.to_str().unwrap(), window, cx));
    });
    for _ in 0..5 {
        cx.run_until_parked();
    }
    let (_, target) = cx.update(|_, cx| {
        app.read(cx).save_tab_as_target(1, cx).unwrap()
    });
    // 关闭目标 tab（idx1），新建未命名 tab 顶替旧下标并输入文本。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(1, window, cx));
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.new_tab(window, cx));
    });
    let new_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[1].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("新 tab 内容", cx));
        ed.entity_id()
    });
    let out = dir.join("out.txt");
    let saved = cx.update(|window, cx| {
        app.update(cx, |app, cx| app.finish_save_tab_as(target, &out, cx))
    });
    assert!(!saved, "目标实体身份已不在应安全中止返回 false");
    assert!(!out.exists(), "身份不符不得写盘");
    let (n, path, text, dirty, id_alive) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = m.tabs.get(1).map(|t| &t.payload);
        (
            m.tabs.len(),
            t.and_then(|p| p.file_path.clone()),
            t.map(|p| p.editor.read(cx).value().to_string())
                .unwrap_or_default(),
            t.map(|p| p.dirty).unwrap_or(false),
            m.tabs.iter().any(|t| t.payload.editor.entity_id() == new_id),
        )
    });
    assert_eq!(n, 2, "新 tab 应保留");
    assert!(id_alive, "新建未命名 tab 身份应保留");
    assert_eq!(path, None, "新 tab 不得被写入旧目标路径");
    assert_eq!(text, "新 tab 内容", "新 tab 内容不得被改动");
    assert!(dirty, "新 tab dirty 应保持");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：未命名关闭路径的另存为对话框挂起期间编辑文本 → 返回后写入最新内容；
/// 因版本已变保留 dirty 且不关闭该 tab（安全中止，不把脏态/新编辑丢掉）。
#[gpui::test]
async fn unnamed_close_dialog_edit_writes_latest_keeps_dirty_and_open(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-unnamed-edit-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let tab_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[0].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("未命名初稿", cx));
        ed.entity_id()
    });
    let (_, target) = cx.update(|_, cx| {
        app.update(cx, |app, cx| app.begin_save_unnamed_and_close(tab_id, cx))
            .expect("未命名 tab 应可进入另存为快照")
    });
    let latest = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[0].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("追加", cx));
        ed.read(cx).value().to_string()
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    assert_ne!(
        cx.update(|_, cx| app.read(cx).tab_content_version(0, cx)),
        target.version,
        "挂起期间编辑应推进内容版本"
    );
    let out = dir.join("unnamed-out.txt");
    let closed = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.finish_save_unnamed_and_close(target, &out, window, cx)
        })
    });
    assert!(!closed, "挂起期间编辑 → dirty 保留 → 不应关闭 tab");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        latest,
        "未命名关闭路径也应写最新有效文本（不得写旧快照）"
    );
    let (len, path, dirty, text, id_alive) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let idx = m
            .tabs
            .iter()
            .position(|t| t.payload.editor.entity_id() == tab_id);
        let t = idx.map(|i| &m.tabs[i].payload);
        (
            m.tabs.len(),
            t.and_then(|p| p.file_path.clone()),
            t.map(|p| p.dirty).unwrap_or(false),
            t.map(|p| p.editor.read(cx).value().to_string())
                .unwrap_or_default(),
            idx.is_some(),
        )
    });
    assert!(id_alive, "tab 应保持打开");
    assert_eq!(len, 1, "不应误关/误增 tab");
    assert_eq!(path.as_deref(), Some(out.as_path()), "tab 路径应更新为另存路径");
    assert!(dirty, "版本已变 → dirty 必须保留");
    assert_eq!(text, latest, "tab 内容应保持最新文本");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：未命名关闭路径挂起期间 tab 重排 → 返回后按实体重定位、写盘并关闭**原**
/// tab，不误关移位后的另一 tab。
#[gpui::test]
async fn unnamed_close_dialog_reorder_saves_and_closes_original_tab(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-unnamed-reorder-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    // tabs [tab0, tab1]；给 tab0 特殊文本、给 tab1（关闭目标）文本。
    let other_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[0].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("别动 tab0", cx));
        ed.entity_id()
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.new_tab(window, cx));
    });
    let target_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[1].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("目标内容", cx));
        ed.entity_id()
    });
    let (_, target) = cx.update(|_, cx| {
        app.update(cx, |app, cx| app.begin_save_unnamed_and_close(target_id, cx))
            .expect("未命名 tab 应可进入另存为快照")
    });
    // 挂起期间重排：目标 tab 1 → 0（[目标, tab0]）。
    cx.update(|_, cx| {
        app.update(cx, |app, cx| app.reorder_tab(1, 0, cx));
    });
    let out = dir.join("unnamed-reorder-out.txt");
    let closed = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.finish_save_unnamed_and_close(target, &out, window, cx)
        })
    });
    assert!(closed, "版本未变应写盘并关闭原目标 tab");
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "目标内容",
        "应写出原目标 tab 的最新内容"
    );
    let (len, target_alive, other_path, other_text, other_dirty) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let target_alive = m
            .tabs
            .iter()
            .any(|t| t.payload.editor.entity_id() == target_id);
        let other = m
            .tabs
            .iter()
            .find(|t| t.payload.editor.entity_id() == other_id)
            .map(|t| &t.payload);
        (
            m.tabs.len(),
            target_alive,
            other.and_then(|p| p.file_path.clone()),
            other.map(|p| p.editor.read(cx).value().to_string()),
            other.map(|p| p.dirty).unwrap_or(false),
        )
    });
    assert_eq!(len, 1, "只应关闭原目标 tab（余 1 tab）");
    assert!(!target_alive, "原目标 tab 应被关闭");
    assert_eq!(other_path, None, "另一 tab 路径不得被写");
    assert_eq!(other_text.as_deref(), Some("别动 tab0"), "另一 tab 内容不得被改动");
    assert!(other_dirty, "另一 tab dirty 不得被清");
    let _ = std::fs::remove_dir_all(&dir);
}

/// batch4D1：未命名关闭路径挂起期间目标 tab 被关闭+新 tab 顶替旧下标 → 返回后身份
/// 已不在应安全中止：不写盘、不删新 tab、不改新 tab 状态。
#[gpui::test]
async fn unnamed_close_dialog_closed_target_aborts_without_writing(cx: &mut TestAppContext) {
    init_test(cx);
    let (app, cx) = add_app(cx);
    cx.simulate_resize(gpui::size(px(980.), px(720.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let dir = std::env::temp_dir().join(format!(
        "vuick-batch4d1-unnamed-closed-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let target_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[0].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("将被关闭", cx));
        ed.entity_id()
    });
    let (_, target) = cx.update(|_, cx| {
        app.update(cx, |app, cx| app.begin_save_unnamed_and_close(target_id, cx))
            .expect("未命名 tab 应可进入另存为快照")
    });
    // 挂起期间关闭目标 tab → 新建未命名 tab 顶替旧下标。
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.remove_tab(0, window, cx));
    });
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.new_tab(window, cx));
    });
    let new_id = cx.update(|_, cx| {
        let a = app.read(cx);
        let ed = a.model.borrow().tabs[0].payload.editor.clone();
        ed.update(cx, |ed, cx| ed.insert_text("新 tab 保留", cx));
        ed.entity_id()
    });
    let out = dir.join("unnamed-closed-out.txt");
    let closed = cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.finish_save_unnamed_and_close(target, &out, window, cx)
        })
    });
    assert!(!closed, "目标身份不在应安全中止返回 false");
    assert!(!out.exists(), "身份不符不得写盘");
    let (len, path, text, dirty, new_alive) = cx.update(|_, cx| {
        let a = app.read(cx);
        let m = a.model.borrow();
        let t = m.tabs.get(0).map(|t| &t.payload);
        (
            m.tabs.len(),
            t.and_then(|p| p.file_path.clone()),
            t.map(|p| p.editor.read(cx).value().to_string())
                .unwrap_or_default(),
            t.map(|p| p.dirty).unwrap_or(false),
            m.tabs.iter().any(|t| t.payload.editor.entity_id() == new_id),
        )
    });
    assert_eq!(len, 1, "新 tab 应保留");
    assert!(new_alive, "新 tab 身份应保留");
    assert_eq!(path, None, "新 tab 不得被写入旧目标路径");
    assert_eq!(text, "新 tab 保留", "新 tab 内容不得被改动");
    assert!(dirty, "新 tab dirty 应保持");
    let _ = std::fs::remove_dir_all(&dir);
}
