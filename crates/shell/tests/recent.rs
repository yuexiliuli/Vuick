//! 「打开最近」域（recent）：记录去重置顶/截断、打开面板四区域/空态/焦点、真实菜单
//! flyout 链路。断言内部与 lib 单测 `src/app/tests/recent.rs` 逐字一致（P1 测试域化）。
//! ⚠ 集成目标下 shell lib 非 test 编译：`record_recent_*`/`open_recent_panel` 等动作经
//! §8.6 外提清单 pub 化访问；`common::init_test` 注入 `VUICK_TEST` 短路持久化写盘。

mod common;

use common::*;

    /// 「打开最近」记录：`record_recent_file/folder` 去重置顶 + 每类 ≤50（纯逻辑断言）。
    #[gpui::test]
    async fn record_recent_dedup_top_and_truncate(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 测试进程共享真实 config 读路径（K8：config 依赖编译不受 cfg!(test) 门控），
        // 先清本实例最近列表，让断言与机器上真实 config 无关。
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        // 去重置顶：文件 a → b → a（重开 a 应置顶且无重复）。
        let a = std::env::temp_dir().join("recent-a.txt");
        let b = std::env::temp_dir().join("recent-b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let (sa, sb) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.record_recent_file(&a);
                app.record_recent_file(&b);
                app.record_recent_file(&a);
            });
        });
        let files = cx.update(|_w, cx| app.read(cx).model.borrow().recent_files.clone());
        assert_eq!(files, vec![sa.clone(), sb.clone()], "重复打开应去重置顶（新→旧）");

        // 文件夹：重复打开只保留一条。
        let dir = std::env::temp_dir().join("recent-dir-dedup");
        let _ = std::fs::create_dir_all(&dir);
        let sd = dir.to_string_lossy().into_owned();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.record_recent_folder(&dir);
                app.record_recent_folder(&dir);
            });
        });
        let folders = cx.update(|_w, cx| app.read(cx).model.borrow().recent_folders.clone());
        assert_eq!(folders, vec![sd.clone()], "文件夹重复打开应只保留一条");

        // 超 50 条 → 最旧被挤出（每类各自独立 ≤50）。
        for i in 0..60 {
            let p = std::env::temp_dir().join(format!("recent-trunc-{i}.txt"));
            std::fs::write(&p, "x").unwrap();
            cx.update(|_w, cx| {
                app.update(cx, |app, _| app.record_recent_file(&p));
            });
        }
        let files = cx.update(|_w, cx| app.read(cx).model.borrow().recent_files.clone());
        assert_eq!(files.len(), config::limits::RECENT_MAX, "最近文件应截断到 50");
        assert_eq!(
            files[0],
            std::env::temp_dir()
                .join("recent-trunc-59.txt")
                .to_string_lossy()
                .into_owned(),
            "最新一条应排最前"
        );
        assert!(
            !files.contains(&std::env::temp_dir().join("recent-trunc-0.txt").to_string_lossy().into_owned()),
            "最旧一条应被挤出"
        );

        for i in 0..60 {
            let _ = std::fs::remove_file(std::env::temp_dir().join(format!("recent-trunc-{i}.txt")));
        }
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打开文件 / 文件夹成功 → 写入最近记录；打开失败（不可读文本）→ 不记录。
    #[gpui::test]
    async fn open_records_recent_and_failure_does_not(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 清本实例最近列表（K8：config load 无 cfg(test) 门控，勿依赖机器真实 config）。
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        let f = std::env::temp_dir().join("recent-open-good.txt");
        std::fs::write(&f, "hello").unwrap();
        let dir = std::env::temp_dir().join("recent-open-dir");
        let _ = std::fs::create_dir_all(&dir.join("sub"));
        let s = f.to_string_lossy().into_owned();
        let sd = dir.to_string_lossy().into_owned();

        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(&s, window, cx));
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let files = cx.update(|_w, cx| app.read(cx).model.borrow().recent_files.clone());
        assert_eq!(files, vec![s.clone()], "打开文件成功应记录最近");

        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_folder_path(dir.clone(), window, cx));
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let folders = cx.update(|_w, cx| app.read(cx).model.borrow().recent_folders.clone());
        assert_eq!(folders, vec![sd.clone()], "打开文件夹成功应记录最近");

        // 不可读文本文件：打开失败早退 → 不记录。
        let bad = std::env::temp_dir().join("recent-open-bad.bin");
        std::fs::write(&bad, [0xFF, 0xFE, 0x00, 0xD8]).unwrap();
        let sb = bad.to_string_lossy().into_owned();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(&sb, window, cx));
        });
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (status_ok, files) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().status_ok, a.model.borrow().recent_files.clone())
        });
        assert!(!status_ok, "打开失败应置失败状态");
        assert!(
            files.iter().all(|p| p != &sb),
            "打开失败不应记录最近（早退分支）"
        );

        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_file(&bad);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打开音频文件进入最近记录（**非重定向路径**）：`media_new_window=false` 时音乐在
    /// 当前窗口打开，`open_file_here` 音频分支应记录最近（修复 2）。判别式：撤掉修复 2
    /// （音频分支 `open_music_path` 后不 record_recent_file）本测试红；修复 1 与本测试
    /// 无关——媒体重定向未触发（`registry_window_count` 恒 1 守卫）。
    #[gpui::test]
    async fn open_audio_records_recent_in_current_window(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 清本实例最近列表（K8：config load 无 cfg(test) 门控，勿依赖机器真实 config）。
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        // 音频夹具：假 .mp3（路由只看扩展名，见 media.rs/音乐库同款姿势；id3 字节不要求
        // 可解码，打开失败停在占位不影响路由断言）。
        let dir = std::env::temp_dir().join(format!(
            "gpui-recent-audio-current-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let s = dir.join("示例曲目.mp3");
        std::fs::write(&s, b"id3").unwrap();
        let ss = s.to_string_lossy().into_owned();

        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                // 断言对象 = 本窗口音乐模式路由：显式关掉媒体重定向开关（默认开），
                // 否则 open_file 会把音频改投同进程新窗口（见 media_window.rs 行为表）。
                app.model.borrow_mut().media_new_window = false;
                app.open_file(&ss, window, cx);
            });
        });
        for _ in 0..8 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
        }
        // 守卫：重定向未触发，确认本测试走的是 open_file_here 音频分支。
        assert_eq!(
            cx.update(|_w, cx| cx.global::<EditorAppRegistry>().windows.len()),
            1,
            "media_new_window=false 应在当前窗口打开（不新开媒体窗口）"
        );
        let (mode, has_view) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().music_mode, a.music.is_some())
        });
        assert!(mode && has_view, "前置：打开音频应进入真实音乐模式（路由成立）");
        let files = cx.update(|_w, cx| app.read(cx).model.borrow().recent_files.clone());
        assert_eq!(files, vec![ss.clone()], "打开音频（当前窗口）应记录最近且置顶");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打开音频文件进入最近记录（**重定向路径**）：`media_new_window=true`（默认）时
    /// `open_file` 把音频交给新开的媒体窗口，由**发起窗口**（主窗口）在重定向分支记录
    /// 最近（修复 1）。判别式：撤掉修复 1（重定向分支 return 前不 record_recent_file）
    /// 本测试红；修复 2 与本测试无关——重定向触发后发起窗不再走 open_file_here
    /// （`registry_window_count` 恒 2 守卫 + 断言的是发起窗模型）。
    #[gpui::test]
    async fn open_audio_records_recent_from_initiating_window_on_redirect(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        let dir = std::env::temp_dir().join(format!(
            "gpui-recent-audio-redir-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let s = dir.join("示例曲目.mp3");
        std::fs::write(&s, b"id3").unwrap();
        let ss = s.to_string_lossy().into_owned();

        // 显式钉死开关（不依赖机器真实 config 的默认值）：开+复用 → 重定向新开媒体窗口。
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.model.borrow_mut().media_new_window = true;
                app.model.borrow_mut().reuse_media_window = true;
                app.open_file(&ss, window, cx);
            });
        });
        for _ in 0..8 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
        }
        // 守卫：重定向确实发生（新开媒体窗口），本测试走的正是重定向记录分支。
        assert_eq!(
            cx.update(|_w, cx| cx.global::<EditorAppRegistry>().windows.len()),
            2,
            "media_new_window=true 应重定向新开媒体窗口"
        );
        // 发起窗口（主窗口）「最近打开」应含该音频：本会话内主窗口立即可见。
        let files = cx.update(|_w, cx| app.read(cx).model.borrow().recent_files.clone());
        assert_eq!(files, vec![ss.clone()], "重定向打开音频应由发起窗记录最近且置顶");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 统一的「打开最近」面板 → 渲染泵帧（deferred 浮层 + 弹簧淡入）。
    fn pump_panel(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            cx.run_until_parked();
        }
    }

    /// 打开面板的测试辅助：直接走宿主入口（后续各测试不经「文件菜单」链路单独验面板）。
    fn open_panel(app: &Entity<EditorApp>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_recent_panel(window, cx));
        });
        pump_panel(cx);
    }

    /// 经面板驱动入口写入搜索词（`input_entity().set_value` → Change → 面板重算过滤 +
    /// 复位选中；对齐 palette 测试姿势）。写完泵帧让过滤落位。
    fn type_recent_query(app: &Entity<EditorApp>, cx: &mut VisualTestContext, query: &str) {
        cx.update(|window, cx| {
            let panel = app.read(cx).recent_panel.as_ref().cloned().expect("面板应在场");
            let input = panel.read(cx).input_entity().expect("搜索框应已懒建");
            input.update(cx, |s, cx| s.set_value(query, window, cx));
        });
        pump_panel(cx);
    }

    /// 「打开最近」面板是**居中大面板**实体（反馈 2）：面板实体就位、根「recent-panel」
    /// 渲染、列表滚动容器存在（Ctrl+P 同款外壳）。
    #[gpui::test]
    async fn recent_panel_is_centered_large_panel(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        open_panel(&app, cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_some()),
            "面板实体应被宿主持有（单实体）"
        );
        let bounds = cx
            .debug_bounds("recent-panel")
            .expect("居中大面板根应渲染");
        // 面板宽 600、高 = 窗口 2/3（980×720 → 高 480），横向居中。
        assert!(
            (bounds.size.width.as_f32() - 600.).abs() <= 1.0,
            "面板宽应为 600，实际 {}",
            bounds.size.width.as_f32()
        );
        let expect_h = 720.0 * (2.0 / 3.0);
        assert!(
            (bounds.size.height.as_f32() - expect_h).abs() <= 2.0,
            "面板高应为窗口 2/3（{}），实际 {}",
            expect_h,
            bounds.size.height.as_f32()
        );
        let cx_center =
            (bounds.origin.x.as_f32() + bounds.size.width.as_f32() / 2.) - 980.0 / 2.0;
        assert!(cx_center.abs() <= 2.0, "面板应水平居中，实测中心偏移 {cx_center}");
        assert!(cx.debug_bounds("recent-panel-scroll").is_some(), "应有滚动容器");
    }

    /// 「打开最近」面板新形态（All 模式）：顶部搜索框 + 「最近文件夹」「最近文件」两组
    /// （组头含条数）+ 无清空行（2026-11-17 面板内清空行移除，flyout 保留「清空最近记录」）；
    /// 全量展示（不截断到 10）、无 More/Back 行。
    #[gpui::test]
    async fn recent_panel_renders_search_and_two_groups(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 预置最近记录：12 个文件夹（全量展示，不受旧 ≤10 上限）+ 2 个文件。
        let folders: Vec<String> = (0..12)
            .map(|i| std::env::temp_dir().join(format!("recent-rf{i}")).to_string_lossy().into_owned())
            .collect();
        let files: Vec<String> = (0..2)
            .map(|i| std::env::temp_dir().join(format!("recent-file{i}.txt")).to_string_lossy().into_owned())
            .collect();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);
        // 搜索框 + 两组（组头 + 全部行）；无清空 / More/Back。
        assert!(cx.debug_bounds("recent-search-input").is_some(), "应有顶部搜索框");
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "应有文件夹组头");
        assert!(cx.debug_bounds("recent-file-header").is_some(), "应有文件组头");
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "文件夹首行应渲染");
        assert!(cx.debug_bounds("recent-folder-row-11").is_some(), "全量展示第 12 条文件夹（不截断）");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "文件首行应渲染");
        assert!(cx.debug_bounds("recent-file-row-1").is_some(), "文件第 2 行应渲染");
        assert!(cx.debug_bounds("recent-clear").is_none(), "面板内不再有清空行（移至文件菜单 flyout）");
        assert!(cx.debug_bounds("recent-more").is_none(), "全量形态无 More 行");
        assert!(cx.debug_bounds("recent-back").is_none(), "全量形态无返回行");
        assert!(cx.debug_bounds("recent-folder-empty").is_none(), "文件夹非空不显示暂无");
        assert!(cx.debug_bounds("recent-file-empty").is_none(), "文件非空不显示暂无");
    }

    /// 全空 → 单一空态「暂无」（`recent-file-empty`）+ 搜索框；无清空行/行/组头/More。
    #[gpui::test]
    async fn recent_panel_empty_sections_show_none(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 清本实例最近列表（K8：config load 无 cfg(test) 门控，须保证空态起点）。
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        open_panel(&app, cx);
        assert!(cx.debug_bounds("recent-search-input").is_some(), "空态下搜索框仍渲染");
        assert!(cx.debug_bounds("recent-file-empty").is_some(), "全空显示单一空态「暂无」");
        assert!(cx.debug_bounds("recent-clear").is_none(), "面板内不再有清空行（移至文件菜单 flyout）");
        assert!(cx.debug_bounds("recent-folder-header").is_none(), "全空无文件夹组头");
        assert!(cx.debug_bounds("recent-file-header").is_none(), "全空无文件组头");
        assert!(cx.debug_bounds("recent-folder-row-0").is_none(), "全空无文件夹行");
        assert!(cx.debug_bounds("recent-file-row-0").is_none(), "全空无文件行");
        assert!(cx.debug_bounds("recent-more").is_none(), "全空无 More 行");
        assert!(cx.debug_bounds("recent-back").is_none(), "全空无返回行");
    }

    /// 点文件行（有效）→ `open_file` 建 tab + 面板关闭 + 记录去重置顶。
    #[gpui::test]
    async fn click_recent_file_row_opens_file(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join("recent-click-good.txt");
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        open_panel(&app, cx);
        let row = cx
            .debug_bounds("recent-file-row-0")
            .expect("文件行应渲染")
            .center();
        cx.simulate_click(row, Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs, files, panel) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().tabs.len(), a.model.borrow().recent_files.clone(), a.recent_panel.is_some())
        });
        assert_eq!(tabs, tabs_before + 1, "点文件行应打开新选项卡");
        assert_eq!(files, vec![s.clone()], "打开成功后最近记录保持（去重置顶）");
        assert!(!panel, "点行后面板应关闭");
        let _ = std::fs::remove_file(&f);
    }

    /// 焦点探针：点有效文件行打开文件后——面板关闭，且焦点应落在新打开的编辑器上
    /// （不能被面板 dismiss 归还 previous_focus 抢走——动作已带走焦点时不归还）。
    #[gpui::test]
    async fn click_recent_file_row_leaves_focus_on_editor(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join("focus-recent.txt");
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        open_panel(&app, cx);
        let row = cx
            .debug_bounds("recent-file-row-0")
            .expect("文件行应渲染")
            .center();
        cx.simulate_click(row, Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tab_present, panel, focused) = cx.update(|window, cx| {
            let a = app.read(cx);
            (
                a.model.borrow().tabs.get(a.model.borrow().active_tab).map(|t| t.payload.file_path.clone()).flatten().is_some(),
                a.recent_panel.is_some(),
                window.focused(cx),
            )
        });
        assert!(tab_present, "点有效行应打开文件选项卡");
        assert!(!panel, "面板应关闭");
        let expected = cx.update(|_w, cx| app.read(cx).editor_focus_handle(cx));
        assert_eq!(
            focused.as_ref(),
            Some(&expected),
            "点有效行打开文件后焦点应落在新编辑器（不被 previous_focus 抢走）"
        );
        let _ = std::fs::remove_file(&f);
    }

    /// 焦点探针（真实菜单链路）：文件菜单「打开最近…」flyout 次级菜单 → 点有效文件行 →
    /// 打开新选项卡 + **整链关闭**（次级 + 父菜单都不在场），焦点落在新编辑器上
    /// （组件 `activate_flyout` 的非 keep_open 路径：handler 后 dismiss，动作已带走焦点
    /// 则不归还 previous_focus——[`PopupMenu`] 的 `dismiss` focus 归还守卫）。
    #[gpui::test]
    async fn click_recent_file_row_via_file_menu_opens_file_and_closes_chain(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join("focus-menu-recent.txt");
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        // 点标题栏「文件」菜单按钮 → 菜单含「打开最近…」（根行带 › 指示）→ 悬停展开次级。
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        assert!(
            cx.debug_bounds("menu-flyout-chevron-3").is_some(),
            "文件菜单「打开最近…」根行应带 › 箭头指示（flyout 标记）"
        );
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("文件菜单应含「打开最近…」项")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        let row = cx
            .debug_bounds("recent-file-row-0")
            .expect("flyout 次级应含最近文件行")
            .center();
        // 先移入次级子项再点（悬停守卫新鲜：点次级面板不会被父面板 capture 的
        // on_mouse_down_out 当「面板外」误关整链——真实用户路径鼠标必然先悬停再点）。
        cx.simulate_mouse_move(row, None, Default::default());
        pump_panel(cx);
        cx.simulate_click(row, Default::default());
        pump_panel(cx);
        let (tabs, focused, menu_gone, fly_gone) = {
            let tabs = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
            let focused = cx.update(|window, cx| window.focused(cx));
            (tabs, focused, cx.debug_bounds("recent-menu-open").is_none(), cx.debug_bounds("menu-flyout").is_none())
        };
        assert_eq!(tabs, tabs_before + 1, "点 flyout 最近文件行应打开新选项卡");
        assert!(fly_gone, "点行后次级菜单应关闭（menu-flyout 不在场）");
        assert!(menu_gone, "点行后父菜单应整链关闭（recent-menu-open 不在场）");
        let expected = cx.update(|_w, cx| app.read(cx).editor_focus_handle(cx));
        assert_eq!(
            focused.as_ref(),
            Some(&expected),
            "经文件菜单打开最近 → 点有效行后焦点应落在新编辑器"
        );
        let _ = std::fs::remove_file(&f);
    }

    /// 键盘（新面板姿态）：面板打开 → 焦点落顶部搜索框；↓ 把高亮移到首个可导航行
    /// （文件行）；Enter（搜索框 Submit）→ 打开选中的文件行 + 面板关闭。
    #[gpui::test]
    async fn keyboard_selects_and_enter_opens_file(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join("recent-kbd.txt");
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        open_panel(&app, cx);
        // 焦点先落搜索框（面板根获焦 → `sync_search_focus` 拨给输入框）。
        let (focused, input_handle) = cx.update(|window, cx| {
            let panel = app.read(cx).recent_panel.as_ref().unwrap();
            let input = panel.read(cx).input_entity().expect("搜索框应已懒建");
            (window.focused(cx), input.read(cx).focus_handle(cx))
        });
        assert_eq!(
            focused.as_ref(),
            Some(&input_handle),
            "打开后焦点应落在搜索框"
        );
        // ↓ → 选中首个可导航行（文件行）→ Enter 打开。
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs, panel) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().tabs.len(), a.recent_panel.is_some())
        });
        assert_eq!(tabs, tabs_before + 1, "↓+Enter 应打开选中的文件行");
        assert!(!panel, "Enter 后面板应关闭");
        let _ = std::fs::remove_file(&f);
    }

    /// 搜索过滤（面板驱动入口 `input_entity().set_value` → Change → 即时重算）：按
    /// 「名称/父路径」大小写不敏感子串过滤、0 命中组整体隐藏、命中组内保 MRU 相对序
    /// （不重排）；清空输入 → 恢复全量两组。
    #[gpui::test]
    async fn recent_panel_search_filters_groups(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let base = std::env::temp_dir();
        // 文件夹：f0/f1 共享父路径含 "AlphaDir"；f2 名称含 "ProjectAlpha"。
        let f0 = base.join("AlphaDir").join("ProjectAlpha").to_string_lossy().into_owned();
        let f1 = base.join("AlphaDir").join("ProjectBeta").to_string_lossy().into_owned();
        let f2 = base.join("OmegaDir").join("ProjectAlpha").to_string_lossy().into_owned();
        let folders = vec![f0, f1, f2];
        // 文件：l0/l1 名称含 "report"（大小写不一）；l2 名称含 "alpha"（不含 "report"）。
        let l0 = base.join("Docs").join("Report.txt").to_string_lossy().into_owned();
        let l1 = base.join("Docs").join("report-final.txt").to_string_lossy().into_owned();
        let l2 = base.join("Mix").join("AlphaNotes.md").to_string_lossy().into_owned();
        let files = vec![l0, l1, l2];
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);
        // 无输入 → 全量两组（3 文件夹 + 3 文件，行下标从 0 连续）。
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "全量含文件夹组头");
        assert!(cx.debug_bounds("recent-folder-row-2").is_some(), "全量含第 3 文件夹行");
        assert!(cx.debug_bounds("recent-file-row-2").is_some(), "全量含第 3 文件行");
        // 组头数字（评审 P2-1，K177 推导）：组头文本「最近文件夹 (N)」的 N = 过滤后组内
        // 条数（`Line::Header.count` = `visible_*.len()`，recent_panel.rs:258-266），与行集合
        // 同源（同一 `filtered_groups` 输出）→ 用真实渲染行下标闭区间钉死 N：
        // 全量 = 全集条数（文件夹/文件各 3：row-2 在场、row-3 缺席）。
        assert!(cx.debug_bounds("recent-file-header").is_some(), "全量含文件组头");
        assert!(cx.debug_bounds("recent-folder-row-3").is_none(), "全量文件夹恰 3 条（组头数字=3）");
        assert!(cx.debug_bounds("recent-file-row-3").is_none(), "全量文件恰 3 条（组头数字=3）");

        // 查询 "alpha"：f0/f1（父路径 AlphaDir）/f2（名称）+ l2（名称）命中；l0/l1 不命中。
        type_recent_query(&app, cx, "alpha");
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "alpha 命中文件夹组");
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "f0 命中（父路径）");
        assert!(cx.debug_bounds("recent-folder-row-1").is_some(), "f1 命中（父路径，大小写不敏感）");
        assert!(cx.debug_bounds("recent-folder-row-2").is_some(), "f2 命中（名称）");
        assert!(cx.debug_bounds("recent-folder-row-3").is_none(), "文件夹仅 3 条命中");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "l2 命中（名称）");
        assert!(cx.debug_bounds("recent-file-row-1").is_none(), "文件组仅 1 条命中（l0/l1 不含 alpha）");
        // 过滤后条数（K177）：文件夹 3（f0/f1/f2）、文件 1（l2）——组头数字应显示过滤后条数
        //（「最近文件夹 (3)」「最近文件 (1)」），与上面行闭合区间一致。
        assert!(cx.debug_bounds("recent-file-header").is_some(), "过滤后文件组头应仍在（N=1）");

        // 查询 "report"：仅文件组命中（l0/l1），文件夹组 0 命中整体隐藏。
        type_recent_query(&app, cx, "report");
        assert!(cx.debug_bounds("recent-file-header").is_some(), "report 命中文件组");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "l0 命中");
        assert!(cx.debug_bounds("recent-file-row-1").is_some(), "l1 命中（大小写不敏感）");
        assert!(cx.debug_bounds("recent-file-row-2").is_none(), "文件仅 2 条命中");
        assert!(cx.debug_bounds("recent-folder-header").is_none(), "0 命中文件夹组整体隐藏");
        assert!(cx.debug_bounds("recent-folder-row-0").is_none(), "文件夹行不可见");
        // 命中组内保 MRU 相对序（不重排）：row-0 在 row-1 上方。
        let (r0, r1) = (
            cx.debug_bounds("recent-file-row-0").expect("row-0 应在场").center(),
            cx.debug_bounds("recent-file-row-1").expect("row-1 应在场").center(),
        );
        assert!(r0.y < r1.y, "命中组内应保 MRU 相对顺序（不重排）");

        // 清空输入 → 恢复全量两组。
        type_recent_query(&app, cx, "");
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "清空后文件夹组头恢复");
        assert!(cx.debug_bounds("recent-folder-row-2").is_some(), "清空后全量文件夹恢复");
        assert!(cx.debug_bounds("recent-file-header").is_some(), "清空后文件组头恢复");
        assert!(cx.debug_bounds("recent-file-row-2").is_some(), "清空后全量文件恢复");
    }

    /// 搜索态下回车：键入命中关键词 → 过滤后候选唯一 → Enter（搜索框 Submit，Change 已
    /// 复位选中、无显式高亮 → 打开「第一个候选」）→ 打开目标文件 + 面板关闭。
    #[gpui::test]
    async fn recent_panel_enter_opens_file_from_search(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join("recent-search-kbd.txt");
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        open_panel(&app, cx);
        // 键入命中关键词 → 单个候选可见（行下标 0）。
        type_recent_query(&app, cx, "recent-search-kbd");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "过滤后首行命中");
        assert!(cx.debug_bounds("recent-file-row-1").is_none(), "过滤后仅 1 条");
        // Enter（搜索框持焦）→ 打开第一个候选。
        cx.simulate_keystrokes("enter");
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs, panel) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().tabs.len(), a.recent_panel.is_some())
        });
        assert_eq!(tabs, tabs_before + 1, "搜索态回车应打开首个候选文件");
        assert!(!panel, "打开后面板应关闭");
        let _ = std::fs::remove_file(&f);
    }

    /// 点失效文件行 → 从列表移除 + 立即持久化 + 状态栏提示 + 面板关闭（不尝试打开）。
    #[gpui::test]
    async fn click_missing_recent_file_removes_and_status(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let missing = std::env::temp_dir().join("recent-missing.txt");
        let s = missing.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_files = vec![s.clone()]);
        });
        open_panel(&app, cx);
        let row = cx
            .debug_bounds("recent-file-row-0")
            .expect("文件行应渲染")
            .center();
        cx.simulate_click(row, Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs, files, status, status_ok, panel) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (
                a.model.borrow().tabs.len(),
                a.model.borrow().recent_files.clone(),
                a.model.borrow().status.to_string(),
                a.model.borrow().status_ok,
                a.recent_panel.is_some(),
            )
        });
        assert_eq!(tabs, tabs_before, "失效项不应尝试打开");
        assert!(files.is_empty(), "失效项应从最近列表移除");
        assert!(!status_ok, "失效项应置状态为失败");
        assert!(
            status.contains("不存在") && status.contains("已从最近列表移除"),
            "状态栏应提示「不存在，已从最近列表移除」，实际 {status}"
        );
        assert!(!panel, "点失效行后面板应关闭");
    }

    /// 点失效文件夹行 → 同样移除 + 持久化 + 状态栏提示 + 面板关闭。
    #[gpui::test]
    async fn click_missing_recent_folder_removes_and_status(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let missing = std::env::temp_dir().join("recent-missing-dir");
        let s = missing.to_string_lossy().into_owned();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| app.model.borrow_mut().recent_folders = vec![s.clone()]);
        });
        open_panel(&app, cx);
        let row = cx
            .debug_bounds("recent-folder-row-0")
            .expect("文件夹行应渲染")
            .center();
        cx.simulate_click(row, Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (folders, status, status_ok, panel) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().recent_folders.clone(), a.model.borrow().status.to_string(), a.model.borrow().status_ok, a.recent_panel.is_some())
        });
        assert!(folders.is_empty(), "失效文件夹应从最近列表移除");
        assert!(!status_ok, "失效文件夹应置状态为失败");
        assert!(
            status.contains("不存在") && status.contains("已从最近列表移除"),
            "状态栏应提示，实际 {status}"
        );
        assert!(!panel, "点失效文件夹行后面板应关闭");
    }

    /// 面板入口新形态：打开即全量两组（不再有 More/Back 切换）——12 个文件夹全展示、
    /// 组头 + 搜索框都在（无清空行）；mode 恒 All（单实体）。
    #[gpui::test]
    async fn open_panel_shows_full_groups(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folders: Vec<String> = (0..12)
            .map(|i| std::env::temp_dir().join(format!("more-f{i}")).to_string_lossy().into_owned())
            .collect();
        let files: Vec<String> = (0..2)
            .map(|i| std::env::temp_dir().join(format!("more-file{i}.txt")).to_string_lossy().into_owned())
            .collect();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);
        let panel_entity = cx.update(|_w, cx| app.read(cx).recent_panel.clone());
        assert!(panel_entity.is_some(), "面板实体应存在");
        let mode = cx.update(|_w, cx| app.read(cx).recent_panel.clone().unwrap().read(cx).mode());
        assert_eq!(mode, session_store::RecentMode::All, "打开即全量模式");
        assert!(cx.debug_bounds("recent-search-input").is_some(), "打开即含搜索框");
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "打开即含文件夹组头");
        assert!(cx.debug_bounds("recent-file-header").is_some(), "打开即含文件组头");
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "首行仍在");
        assert!(cx.debug_bounds("recent-folder-row-11").is_some(), "打开即展示全部文件夹（12）");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "文件首行应在");
        assert!(cx.debug_bounds("recent-clear").is_none(), "面板内不再有清空行（移至文件菜单 flyout）");
        assert!(cx.debug_bounds("recent-more").is_none(), "无 More 行");
        assert!(cx.debug_bounds("recent-back").is_none(), "无返回行");
        assert!(cx.debug_bounds("recent-panel-scroll").is_some(), "列表应有滚动容器");
    }

    /// 「更多...」真实菜单链路：文件菜单「打开最近…」flyout 点击 `recent-menu-more`
    /// → 打开最近大面板（`app.recent_panel` 实体出现）+ **整链关闭**（次级 + 父菜单）
    /// + 面板渲染：搜索框 + 两组头/行（面板已无清空行，见 2026-11-17 移除）。
    #[gpui::test]
    async fn click_file_menu_recent_more_opens_panel(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir = std::env::temp_dir().join("recent-more-dir");
        let _ = std::fs::create_dir_all(&dir);
        let f = std::env::temp_dir().join("recent-more-file.txt");
        std::fs::write(&f, "data").unwrap();
        let (fd, fs) = (dir.to_string_lossy().into_owned(), f.to_string_lossy().into_owned());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = vec![fd.clone()];
                app.model.borrow_mut().recent_files = vec![fs.clone()];
            });
        });
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_none()),
            "起点面板未开"
        );
        // 打开文件菜单 → 悬停「打开最近…」→ flyout 次级含「更多...」。
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("「打开最近…」应在场")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        assert!(cx.debug_bounds("recent-menu-more").is_some(), "flyout 次级应含「更多...」");
        assert!(cx.debug_bounds("recent-clear").is_some(), "「更多...」后仍应有清空行");
        let more = cx
            .debug_bounds("recent-menu-more")
            .expect("「更多...」应在场")
            .center();
        // 先移入次级再点（悬停守卫新鲜：点次级面板不会被父面板 capture 的
        // on_mouse_down_out 当「面板外」误关整链——真实用户路径鼠标必然先悬停再点）。
        cx.simulate_mouse_move(more, None, Default::default());
        pump_panel(cx);
        cx.simulate_click(more, Default::default());
        pump_panel(cx);
        let (panel_open, fly_gone, menu_gone) = (
            cx.update(|_w, cx| app.read(cx).recent_panel.is_some()),
            cx.debug_bounds("menu-flyout").is_none(),
            cx.debug_bounds("recent-menu-open").is_none(),
        );
        assert!(panel_open, "点「更多...」应打开最近大面板");
        assert!(fly_gone, "点「更多...」后次级菜单应关闭");
        assert!(menu_gone, "点「更多...」后父菜单应整链关闭");
        // 面板渲染：搜索框 + 两组头/行（面板已无清空行，flyout 已保留「清空最近记录」）。
        assert!(cx.debug_bounds("recent-panel").is_some(), "面板根应渲染");
        assert!(cx.debug_bounds("recent-search-input").is_some(), "面板应含搜索框");
        assert!(cx.debug_bounds("recent-folder-header").is_some(), "面板应含文件夹组头");
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "面板应含文件夹行");
        assert!(cx.debug_bounds("recent-file-header").is_some(), "面板应含文件组头");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "面板应含文件行");
        assert!(cx.debug_bounds("recent-clear").is_none(), "面板不再含清空行（移至文件菜单 flyout）");
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 反馈 1/2 新形态（真实菜单链路）：文件菜单「打开最近…」改为 **flyout 悬浮次级菜单**
    /// ——悬停根行 → 右侧展开次级（不再打开居中大面板，recent_panel 存 dormancy）；
    /// 父菜单其它项保持可见（不原地替换）；空最近列表 → 次级显示**单个禁用占位项**
    /// 「暂无最近记录」，点击不可点（菜单保持展开、不打开任何东西）。
    #[gpui::test]
    async fn file_menu_recent_flyout_empty_shows_disabled_placeholder(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        // 清空最近两类（K8：config load 无 cfg(test) 门控，勿依赖机器真实 config）。
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders.clear();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        // 点标题栏「文件」菜单按钮 → 悬停「打开最近…」根行。
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("文件菜单应含「打开最近…」项")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        // 空列表 → 禁用占位项「暂无最近记录」；父项保持可见（反馈 1：不原地替换）。
        assert!(cx.debug_bounds("menu-flyout").is_some(), "悬停「打开最近…」应展开次级");
        assert!(cx.debug_bounds("recent-empty").is_some(), "空列表应显示禁用占位项");
        assert!(cx.debug_bounds("recent-folder-row-0").is_none(), "空列表无文件夹行");
        assert!(cx.debug_bounds("recent-file-row-0").is_none(), "空列表无文件行");
        assert!(cx.debug_bounds("recent-clear").is_none(), "空列表不显示清空行");
        assert!(cx.debug_bounds("recent-menu-more").is_none(), "空列表不显示「更多...」（评审 P2-2 对称断言）");
        assert!(cx.debug_bounds("recent-menu-open").is_some(), "悬停后父项「打开最近…」保持可见");
        assert!(cx.debug_bounds("menu-item-0").is_some(), "悬停后父项「新建文件」保持可见");
        // 点占位项 → 不可点（不打开新 tab、菜单保持展开）。先移入占位项（触发次级面板
        // hover，armed 点击守卫）：真实用户路径鼠标必先悬停面板/行再点；禁用行无自身
        // hover，但面板级 on_hover 会置位 flyout_panel_hover。
        let empty = cx
            .debug_bounds("recent-empty")
            .expect("占位项应在场")
            .center();
        cx.simulate_mouse_move(empty, None, Default::default());
        pump_panel(cx);
        cx.simulate_click(empty, Default::default());
        pump_panel(cx);
        let tabs = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        assert_eq!(tabs, tabs_before, "点禁用占位项不应打开任何东西");
        assert!(cx.debug_bounds("menu-flyout").is_some(), "点禁用占位项后菜单应保持展开");
        assert!(cx.debug_bounds("recent-menu-open").is_some(), "点禁用占位项后父菜单保持展开");
    }

    /// 悬停「打开最近…」→ flyout 次级结构：最近文件夹 ≤10 → 分隔线 → 最近文件 ≤10 →
    /// 分隔线 → 「清空最近记录」；次级顶部 ≈ 根行顶部、左缘贴父菜单右缘（Dropdown 宿主
    /// 未接 parent_pos → 走组件流式兄弟 fallback；近窗缘适配受限，报告已注明，文件菜单
    /// 位于顶部影响小）。父项保持可见。
    #[gpui::test]
    async fn file_menu_recent_flyout_hover_shows_sections_and_geometry(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir = std::env::temp_dir().join("recent-flyout-dir");
        let _ = std::fs::create_dir_all(&dir);
        let f = std::env::temp_dir().join("recent-flyout-file.txt");
        std::fs::write(&f, "data").unwrap();
        let (fd, fs) = (dir.to_string_lossy().into_owned(), f.to_string_lossy().into_owned());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = vec![fd.clone()];
                app.model.borrow_mut().recent_files = vec![fs.clone()];
            });
        });
        // 打开文件菜单 → 悬停「打开最近…」。
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        assert!(
            cx.debug_bounds("menu-flyout-chevron-3").is_some(),
            "「打开最近…」根行应带 › 箭头指示"
        );
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("「打开最近…」应在场")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        // 次级结构：文件夹行 + 文件行 + 清空行（分隔线不单独可断言 debug 时以结构行为主）。
        assert!(cx.debug_bounds("menu-flyout").is_some(), "悬停应展开次级");
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "次级应含最近文件夹行");
        assert!(cx.debug_bounds("recent-file-row-0").is_some(), "次级应含最近文件行");
        assert!(cx.debug_bounds("recent-clear").is_some(), "次级应含「清空最近记录」行");
        // 父项保持可见。
        assert!(cx.debug_bounds("recent-menu-open").is_some(), "父项保持可见");
        assert!(cx.debug_bounds("menu-item-0").is_some(), "父菜单其它项保持可见");
        // 几何：次级顶部 ≈ 「打开最近…」行顶部（容差内）；左缘贴父菜单右缘（右邻、不压父）。
        let fly = cx.debug_bounds("menu-flyout").expect("次级应在场");
        let row = cx.debug_bounds("recent-menu-open").expect("根行应在场");
        let panel = cx.debug_bounds("menu-panel").expect("父面板应在场");
        let dy = (fly.top() - row.top()).abs();
        assert!(dy <= px(6.), "次级顶部应≈「打开最近…」行顶部，实际差 {dy:?}");
        let dx = fly.left() - panel.right();
        assert!(dx >= -px(6.), "次级左缘应贴父菜单右缘（右邻），实际偏移 {dx:?}");
        assert!(fly.right() > panel.right(), "次级应在父菜单右缘右侧");
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 点「清空最近记录」→ 两类最近列表清空 + 落盘 + **整链关闭**（次级 + 父菜单）。
    #[gpui::test]
    async fn file_menu_recent_flyout_clear_empties_and_closes_chain(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let dir = std::env::temp_dir().join("recent-clear-flyout-dir");
        let _ = std::fs::create_dir_all(&dir);
        let f = std::env::temp_dir().join("recent-clear-flyout.txt");
        std::fs::write(&f, "data").unwrap();
        let (fd, fs) = (dir.to_string_lossy().into_owned(), f.to_string_lossy().into_owned());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = vec![fd.clone()];
                app.model.borrow_mut().recent_files = vec![fs.clone()];
            });
        });
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("「打开最近…」应在场")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        let clear = cx
            .debug_bounds("recent-clear")
            .expect("清空行应在场")
            .center();
        // 先移入次级再点（见 file 行点击测试注释：悬停守卫新鲜，点次级不误触面板外关闭）。
        cx.simulate_mouse_move(clear, None, Default::default());
        pump_panel(cx);
        cx.simulate_click(clear, Default::default());
        pump_panel(cx);
        let (folders, files) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.model.borrow().recent_folders.clone(), a.model.borrow().recent_files.clone())
        });
        assert!(folders.is_empty() && files.is_empty(), "清空应清两类最近记录");
        assert!(cx.debug_bounds("menu-flyout").is_none(), "清空后次级应关闭");
        assert!(cx.debug_bounds("recent-menu-open").is_none(), "清空后父菜单应整链关闭");
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 判据夹具：生成 > 一屏且含超长行的合成 .rs 文件（不依赖 target/测试.rs）。
    fn write_long_editor_fixture(tag: &str) -> std::path::PathBuf {
        let f = std::env::temp_dir().join(format!("{tag}-{}.rs", std::process::id()));
        let mut text = String::from("let long = \"");
        text.push_str(&"x".repeat(600));
        text.push_str("\";\n");
        for i in 0..400 {
            text.push_str(&format!("let l{i} = {i};\n"));
        }
        std::fs::write(&f, &text).unwrap();
        f
    }

    /// 在 `pos` 派发一次像素滚轮并泵帧（deferred 浮层/滚动容器重排落位）。
    fn wheel_at(cx: &mut VisualTestContext, pos: gpui::Point<gpui::Pixels>, dx: f32, dy: f32) {
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::Point::new(px(dx), px(dy))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        pump_panel(cx);
    }

    /// 滚轮不穿透（最近面板）：面板列表内滚轮只滚自身（offset 变），背后 CodeEditor
    /// 滚动偏移不变；滚到 max_offset 边界追加滚轮、鼠标在搜索框（非滚动区）上滚均不穿透；
    /// 关闭面板后编辑器竖向/横向滚轮恢复正常。
    #[gpui::test]
    async fn recent_panel_wheel_does_not_penetrate_editor(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = write_long_editor_fixture("recent-wheel-long");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(f.to_str().unwrap(), window, cx));
        });
        pump_panel(cx);
        let editor = cx.update(|_w, cx| {
            let a = app.read(cx);
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .editor
                .clone()
        });
        // 预置 40 个最近文件夹让面板列表溢出可滚。
        let folders: Vec<String> = (0..40)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-wheel-dir-{i}"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        open_panel(&app, cx);
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        let panel_offset = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| panel.read(cx).scroll_handle().offset().y.as_f32())
        };
        let panel_max = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| panel.read(cx).scroll_handle().max_offset().y.as_f32())
        };
        let desired = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| editor.read(cx).test_desired_scroll_px())
        };
        let list = cx
            .debug_bounds("recent-panel-scroll")
            .expect("最近列表滚动容器应渲染");
        let list_center = list.center();
        let max_off = panel_max(cx);
        assert!(max_off > 1.0, "夹具前提：最近列表应溢出可滚（max={max_off}）");
        let ed_before = desired(cx);
        assert_eq!(ed_before, 0.0, "初始编辑器在顶部");
        let p0 = panel_offset(cx);
        wheel_at(cx, list_center, 0.0, -120.0);
        let p1 = panel_offset(cx);
        assert!(p1 < p0 - 1.0, "面板列表内滚轮应滚自身（{p0:.0} → {p1:.0}）");
        assert_eq!(desired(cx), ed_before, "面板列表内滚轮不得穿透滚动编辑器");

        // 边界档：滚到 max_offset 后追加滚轮仍不穿透。
        wheel_at(cx, list_center, 0.0, -100_000.0);
        let max_now = panel_max(cx);
        let p_boundary = panel_offset(cx);
        assert!(
            (p_boundary + max_now).abs() <= 2.0,
            "应滚到 max_offset 边界（offset={p_boundary:.1}, max=-{max_now:.1}）"
        );
        wheel_at(cx, list_center, 0.0, -120.0);
        assert!(
            (panel_offset(cx) + panel_max(cx)).abs() <= 2.0,
            "到边界后继续滚应停在边界"
        );
        assert_eq!(desired(cx), ed_before, "边界追加滚轮也不得穿透编辑器");

        // 搜索框（非滚动区）上滚轮：同样不得穿透。
        let search = cx
            .debug_bounds("recent-search-input")
            .expect("搜索框应渲染");
        let p_before_search = panel_offset(cx);
        wheel_at(cx, search.center(), 0.0, -120.0);
        assert_eq!(desired(cx), ed_before, "鼠标在面板搜索框上滚轮不得穿透编辑器");
        assert!(
            (panel_offset(cx) - p_before_search).abs() <= 1.0,
            "搜索框非滚动区，面板列表不应滚动"
        );

        // 关闭面板后正常滚轮恢复（纵向 + 横向）。
        cx.simulate_keystrokes("escape");
        pump_panel(cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_none()),
            "Esc 应关闭最近面板"
        );
        let ed_bounds = cx.debug_bounds("code-editor").expect("编辑区应渲染");
        let ed_center = ed_bounds.center();
        let before_v = desired(cx);
        wheel_at(cx, ed_center, 0.0, -120.0);
        assert!(
            desired(cx) > before_v + 1.0,
            "关闭面板后竖向滚轮应恢复滚编辑器（{before_v:.0} → {:.0}）",
            desired(cx)
        );
        let hmax = cx.update(|_w, cx| editor.read(cx).test_hscroll_max_px());
        assert!(hmax > 1.0, "夹具前提：超长行应可横向滚动（hmax={hmax}）");
        let h0 = cx.update(|_w, cx| editor.read(cx).test_hscroll_px());
        wheel_at(cx, ed_center, 120.0, 0.0);
        let h1 = cx.update(|_w, cx| editor.read(cx).test_hscroll_px());
        assert!(
            h1 > h0 + 1.0,
            "关闭面板后横向滚轮应恢复滚编辑器（{h0:.0} → {h1:.0}）"
        );
        let _ = std::fs::remove_file(&f);
    }

    /// 滚轮不穿透（PopupMenu / 文件菜单 flyout）：菜单面板与次级面板区域内滚轮
    /// 不滚动背后编辑器；菜单项 hover/点击仍正常（点「新建文件」建新 tab 并关闭菜单）。
    #[gpui::test]
    async fn popup_menu_wheel_does_not_penetrate_editor(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = write_long_editor_fixture("menu-wheel-long");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(f.to_str().unwrap(), window, cx));
        });
        pump_panel(cx);
        let editor = cx.update(|_w, cx| {
            let a = app.read(cx);
            a.model.borrow().tabs[a.model.borrow().active_tab]
                .payload
                .editor
                .clone()
        });
        let desired = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| editor.read(cx).test_desired_scroll_px())
        };
        let ed_before = desired(cx);
        assert_eq!(ed_before, 0.0, "初始编辑器在顶部");

        // 文件菜单面板区域滚轮。
        cx.simulate_click(gpui::Point::new(px(36.), px(16.)), Default::default());
        pump_panel(cx);
        let menu = cx.debug_bounds("menu-panel").expect("文件菜单面板应渲染");
        wheel_at(cx, menu.center(), 0.0, -120.0);
        assert_eq!(desired(cx), ed_before, "菜单面板区域滚轮不得穿透编辑器");
        assert!(cx.debug_bounds("menu-panel").is_some(), "滚轮后菜单应保持展开");

        // 悬停「打开最近…」展开 flyout → flyout 区域滚轮。
        let root = cx
            .debug_bounds("recent-menu-open")
            .expect("「打开最近…」项应在场")
            .center();
        cx.simulate_mouse_move(root, None, Default::default());
        pump_panel(cx);
        let fly = cx.debug_bounds("menu-flyout").expect("菜单 flyout 应展开");
        wheel_at(cx, fly.center(), 0.0, -120.0);
        assert_eq!(desired(cx), ed_before, "菜单 flyout 区域滚轮不得穿透编辑器");
        assert!(cx.debug_bounds("menu-flyout").is_some(), "滚轮后 flyout 应保持展开");

        // 菜单项 hover/点击仍正常：点「新建文件」建新选项卡并关闭菜单。
        let item = cx
            .debug_bounds("menu-item-0")
            .expect("「新建文件」项应在场")
            .center();
        cx.simulate_mouse_move(item, None, Default::default());
        pump_panel(cx);
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.simulate_click(item, Default::default());
        pump_panel(cx);
        let tabs_after = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        assert_eq!(
            tabs_after,
            tabs_before + 1,
            "滚轮后菜单项点击仍应正常（新建文件）"
        );
        assert!(
            cx.debug_bounds("menu-panel").is_none(),
            "点击菜单项后菜单应关闭"
        );
        let _ = std::fs::remove_file(&f);
    }

    /// 统计当前帧物化的 `prefix{i}` 行数（i ∈ 0..cap）。`debug_bounds` 需要 `&'static str`，
    /// 测试内一次性 leak（仅测试进程短命，不进入生产）。
    fn count_recent_rows(cx: &mut VisualTestContext, prefix: &str, cap: usize) -> usize {
        (0..cap)
            .filter(|i| {
                let name: &'static str =
                    Box::leak(format!("{prefix}{i}").into_boxed_str());
                cx.debug_bounds(name).is_some()
            })
            .count()
    }

    /// 满列表（50+50 = 102 行）虚拟化判别式 + 几何保持 + 底部行点击映射：
    /// - 仅物化可视带 + 上下缓冲（远小于 102；撤虚拟化此断言必红）；
    /// - 内容总高（各行 26 + 间距 1 + 容器上下 padding 4×2）与旧全量布局一致，
    ///   `max_offset = content_h - viewport_h`；
    /// - 滚到底部后末行物化、点击打开对应文件（全局行索引不错位）。
    #[gpui::test]
    async fn recent_panel_virtualizes_full_list_rows_and_preserves_geometry(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folders: Vec<String> = (0..50)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-virt-dir-{i}"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let last_real = std::env::temp_dir().join(format!(
            "recent-virt-last-{}.txt",
            std::process::id()
        ));
        std::fs::write(&last_real, "data").unwrap();
        let last_path = last_real.to_string_lossy().into_owned();
        let mut files: Vec<String> = (0..49)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-virt-file-{i}.txt"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        files.push(last_path.clone());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);

        let folder_rows = count_recent_rows(cx, "recent-folder-row-", 50);
        let file_rows = count_recent_rows(cx, "recent-file-row-", 50);
        assert!(
            folder_rows + file_rows <= 30,
            "满列表应虚拟化：物化行应 ≤ 可视行+2×缓冲(4)，实际 folders={folder_rows} files={file_rows}"
        );
        assert!(
            folder_rows + file_rows < 100,
            "满列表不得全量物化（102 行夹具：100 条目行）"
        );
        assert!(cx.debug_bounds("recent-folder-row-0").is_some(), "首行应物化");
        assert!(
            cx.debug_bounds("recent-file-row-49").is_none(),
            "底部末行首屏不应物化（虚拟化带外）"
        );

        // 精确高度模型：各行 26px、行间距 1px、滚动容器上下 padding 4px。
        let row0 = cx
            .debug_bounds("recent-folder-row-0")
            .expect("首行应在场");
        let row1 = cx
            .debug_bounds("recent-folder-row-1")
            .expect("第二行应在场");
        assert!(
            (row0.size.height.as_f32() - 26.0).abs() <= 0.5,
            "行高应为 26，实际 {}",
            row0.size.height.as_f32()
        );
        assert!(
            ((row1.origin.y - row0.origin.y).as_f32() - 27.0).abs() <= 0.5,
            "行节距应为 26+1=27，实际 {}",
            (row1.origin.y - row0.origin.y).as_f32()
        );
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        let (max_off, viewport_h) = cx.update(|_w, cx| {
            let h = panel.read(cx).scroll_handle();
            (h.max_offset().y.as_f32(), h.bounds().size.height.as_f32())
        });
        let total_lines = 102usize;
        let expected_content_h =
            total_lines as f32 * 26.0 + (total_lines - 1) as f32 * 1.0 + 2.0 * 4.0;
        assert!(viewport_h > 0.0, "滚动视口高应已布局");
        assert!(
            (max_off - (expected_content_h - viewport_h)).abs() <= 1.0,
            "滚动量程应与全量布局一致：max_off={max_off} content_h={expected_content_h} viewport={viewport_h}"
        );

        // 滚到底部：末行应物化且可见，物化行数仍在带内。
        let list_center = cx
            .debug_bounds("recent-panel-scroll")
            .expect("滚动容器应渲染")
            .center();
        wheel_at(cx, list_center, 0.0, -100_000.0);
        let bottom_folder_rows = count_recent_rows(cx, "recent-folder-row-", 50);
        let bottom_file_rows = count_recent_rows(cx, "recent-file-row-", 50);
        assert!(
            bottom_folder_rows + bottom_file_rows <= 30,
            "底部应仍只物化可视带，实际 folders={bottom_folder_rows} files={bottom_file_rows}"
        );
        let last_bounds = cx
            .debug_bounds("recent-file-row-49")
            .expect("滚到底应物化文件末行");
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.simulate_click(last_bounds.center(), Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs_after, panel_open, active_path) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let active = m.tabs.get(m.active_tab).and_then(|t| t.payload.file_path.clone());
            (m.tabs.len(), a.recent_panel.is_some(), active)
        });
        assert_eq!(tabs_after, tabs_before + 1, "点击末行应打开对应文件");
        assert!(!panel_open, "点击后面板应关闭");
        assert_eq!(
            active_path,
            Some(last_real.clone()),
            "末行点击应打开最后一个文件（全局索引映射不错位）"
        );
        let _ = std::fs::remove_file(&last_real);
    }

    /// 缓存失效源集中 + 虚拟化键盘确保可见 + 过滤复位：
    /// - hover / 滚轮帧不得重建缓存（`cache_build_count` 不变）；query Change 重建一次；
    /// - 过滤后滚动偏移复位顶部；清空 query 再重建一次；
    /// - 虚拟化列表连续 ↓ 选中带外行时自动滚入可视区，Enter 打开对应文件（全局索引入树）。
    #[gpui::test]
    async fn recent_panel_cache_invalidation_and_keyboard_ensure_visible(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folders: Vec<String> = (0..50)
            .map(|i| {
                let tag = if i % 2 == 0 { "alpha" } else { "beta" };
                std::env::temp_dir()
                    .join(format!("recent-cache-{tag}-dir-{i}"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let first_real = std::env::temp_dir().join(format!(
            "recent-cache-alpha-first-{}.txt",
            std::process::id()
        ));
        std::fs::write(&first_real, "data").unwrap();
        let first_path = first_real.to_string_lossy().into_owned();
        let mut files: Vec<String> = vec![first_path.clone()];
        for i in 1..50 {
            let tag = if i % 2 == 0 { "alpha" } else { "beta" };
            files.push(
                std::env::temp_dir()
                    .join(format!("recent-cache-{tag}-file-{i}.txt"))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        let cache_builds = |cx: &mut VisualTestContext| -> u64 {
            cx.update(|_w, cx| panel.read(cx).cache_build_count())
        };
        let panel_offset_y = |cx: &mut VisualTestContext| -> f32 {
            cx.update(|_w, cx| panel.read(cx).scroll_handle().offset().y.as_f32())
        };
        assert_eq!(cache_builds(cx), 1, "打开面板仅构建一次行缓存");

        // hover 行：弹簧帧重绘但不重建过滤/缓存。
        let row0 = cx
            .debug_bounds("recent-folder-row-0")
            .expect("首行应在场")
            .center();
        cx.simulate_mouse_move(row0, None, Default::default());
        pump_panel(cx);
        assert_eq!(cache_builds(cx), 1, "hover/动画帧不得重建缓存");

        // 滚轮滚动：仍不重建缓存。
        let list_center = cx
            .debug_bounds("recent-panel-scroll")
            .expect("滚动容器应渲染")
            .center();
        wheel_at(cx, list_center, 0.0, -240.0);
        assert_eq!(cache_builds(cx), 1, "滚轮滚动帧不得重建缓存");
        assert!(panel_offset_y(cx) < -100.0, "滚轮后应已离开顶部");

        // 查询过滤：重建一次 + 滚动复位顶部（命中 ~52 行仍走虚拟化）。
        type_recent_query(&app, cx, "alpha");
        assert_eq!(cache_builds(cx), 2, "query 变化应恰好重建一次缓存");
        assert!(
            panel_offset_y(cx).abs() <= 0.5,
            "过滤后滚动偏移应复位顶部，实际 {}",
            panel_offset_y(cx)
        );
        assert!(
            cx.debug_bounds("recent-folder-row-0").is_some(),
            "过滤后首行应在顶部物化"
        );

        // 清空 query：再重建一次 + 恢复全量顶部。
        type_recent_query(&app, cx, "");
        assert_eq!(cache_builds(cx), 3, "清空 query 应恰好再重建一次");
        assert!(panel_offset_y(cx).abs() <= 0.5, "清空后滚动复位顶部");

        // 虚拟化键盘：连续 ↓ 到首个文件行（50 个文件夹后可导航项 + 1 → files[0]），
        // 选中行带外时自动滚入可视区；键盘操作不重建缓存。
        for _ in 0..51 {
            cx.simulate_keystrokes("down");
        }
        pump_panel(cx);
        assert_eq!(cache_builds(cx), 3, "键盘上下键不得重建缓存");
        assert!(
            panel_offset_y(cx) < -1.0,
            "选中带外文件行应自动滚入可视区，实际 offset={}",
            panel_offset_y(cx)
        );
        assert!(
            cx.debug_bounds("recent-file-row-0").is_some(),
            "滚入可视区后选中文件行应已物化"
        );
        cx.simulate_keystrokes("enter");
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (panel_open, active_path) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let active = m.tabs.get(m.active_tab).and_then(|t| t.payload.file_path.clone());
            (a.recent_panel.is_some(), active)
        });
        assert!(!panel_open, "Enter 打开文件后面板应关闭");
        assert_eq!(
            active_path,
            Some(first_real.clone()),
            "虚拟化键盘选中 + Enter 应打开对应文件（不因行虚拟化错位）"
        );
        let _ = std::fs::remove_file(&first_real);
    }

    /// 被动行 + 容器级命中判别式（hover 路径）：容器坐标按 ListLayout 映射可导航行；
    /// hover 组头（非可导航）不选中并清旧 hover 行；移出列表清 hover；键盘改选其它行后
    /// 移出不得误清键盘选中；点击组头不激活不关面板。
    #[gpui::test]
    async fn recent_container_hover_skips_headers_and_clears_on_leave(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folders: Vec<String> = (0..3)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-hover-dir-{i}"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files.clear();
            });
        });
        open_panel(&app, cx);
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        let row0 = cx
            .debug_bounds("recent-folder-row-0")
            .expect("文件夹首行 debug_selector 应仍在")
            .center();
        let row1 = cx
            .debug_bounds("recent-folder-row-1")
            .expect("文件夹第 2 行应在场")
            .center();
        let header = cx
            .debug_bounds("recent-folder-header")
            .expect("文件夹组头应在场")
            .center();
        // 布局：0=组头(不可导航), 1=folder-row-0, 2=folder-row-1, 3=folder-row-2。
        cx.simulate_mouse_move(row0, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(1),
            "hover folder-row-0 应选中布局行 1"
        );
        // 移到组头（非可导航）：离开旧 hover 行 → 清选中；组头不得被选中。
        cx.simulate_mouse_move(header, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            None,
            "移到组头应清旧 hover 选中且不选中组头"
        );
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).prev_selected_line()),
            Some(1),
            "selected 清 None 时旧行 1 应记入 prev_selected（淡出弹簧）"
        );
        // 点击组头：无激活、面板保持打开。
        cx.simulate_click(header, Default::default());
        pump_panel(cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_some()),
            "点击不可导航组头不得关闭面板"
        );
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            None,
            "点击组头不得产生选中"
        );

        cx.simulate_mouse_move(row1, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(2),
            "hover folder-row-1 应选中布局行 2"
        );
        // 移到搜索框（列表容器外）→ 清 hover 选中。
        let search = cx
            .debug_bounds("recent-search-input")
            .expect("搜索框应渲染")
            .center();
        cx.simulate_mouse_move(search, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            None,
            "移出列表应清 hover 选中"
        );

        // 悬停行 1 → 键盘 ↓ 改选行 2 → 移出列表不得清键盘选中。
        cx.simulate_mouse_move(row0, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(1),
            "再次 hover folder-row-0 选中行 1"
        );
        cx.simulate_keystrokes("down");
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(2),
            "↓ 应从 hover 行 1 移到行 2"
        );
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).prev_selected_line()),
            Some(1),
            "键盘 1→2 时 prev_selected_line 应为 1"
        );
        cx.simulate_mouse_move(search, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(2),
            "鼠标移出不得误清键盘所选行 2"
        );

        cx.simulate_keystrokes("escape");
        pump_panel(cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_none()),
            "Esc 应关闭最近面板"
        );
    }

    /// 被动行 + 容器级命中判别式（click 路径）：键盘先选中文件夹行后点击文件行，
    /// 容器点击按布局映射激活**被点击的文件行**（不取当前 selected 行）并关闭面板。
    #[gpui::test]
    async fn recent_click_activates_clicked_row_after_keyboard_move(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folder = std::env::temp_dir()
            .join("recent-click-kbd-dir")
            .to_string_lossy()
            .into_owned();
        let f = std::env::temp_dir().join(format!(
            "recent-click-kbd-{}.txt",
            std::process::id()
        ));
        std::fs::write(&f, "data").unwrap();
        let s = f.to_string_lossy().into_owned();
        let tabs_before = cx.update(|_w, cx| app.read(cx).model.borrow().tabs.len());
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = vec![folder.clone()];
                app.model.borrow_mut().recent_files = vec![s.clone()];
            });
        });
        open_panel(&app, cx);
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        // 布局：0=文件夹组头, 1=文件夹行, 2=文件组头, 3=文件行。
        cx.simulate_keystrokes("down");
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(1),
            "↓ 应选中首个可导航行（文件夹行 1）"
        );
        let file_row = cx
            .debug_bounds("recent-file-row-0")
            .expect("文件行应渲染")
            .center();
        cx.simulate_click(file_row, Default::default());
        for _ in 0..5 {
            cx.run_until_parked();
        }
        let (tabs_after, panel_open, active_path) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let m = a.model.borrow();
            let active = m.tabs.get(m.active_tab).and_then(|t| t.payload.file_path.clone());
            (m.tabs.len(), a.recent_panel.is_some(), active)
        });
        assert_eq!(tabs_after, tabs_before + 1, "点击文件行应打开新选项卡");
        assert!(!panel_open, "点击文件行后面板应关闭");
        assert_eq!(
            active_path,
            Some(f.clone()),
            "应激活被点击的文件行（布局行 3），而非当前 selected 文件夹行"
        );
        let _ = std::fs::remove_file(&f);
    }

    /// P1-2 判别式：鼠标落在可导航行后**静止不动**，仅用滚轮滚动（含滚到底），
    /// selected_line 必须跟随指针下新可导航行（旧行滚出物化带不得滞留选中）。
    #[gpui::test]
    async fn recent_scroll_follows_stationary_pointer_selection(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let folders: Vec<String> = (0..50)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-sync-dir-{i}"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let files: Vec<String> = (0..50)
            .map(|i| {
                std::env::temp_dir()
                    .join(format!("recent-sync-file-{i}.txt"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        cx.update(|_w, cx| {
            app.update(cx, |app, _| {
                app.model.borrow_mut().recent_folders = folders.clone();
                app.model.borrow_mut().recent_files = files.clone();
            });
        });
        open_panel(&app, cx);
        let panel = cx.update(|_w, cx| {
            app.read(cx).recent_panel.clone().expect("最近面板应在场")
        });
        // 布局行：0=文件夹组头，1=recent-folder-row-0，2=row-1，3=row-2，51=文件组头，
        // 52+i=recent-file-row-i（可导航）。
        let pointer = cx
            .debug_bounds("recent-folder-row-2")
            .expect("文件夹行 2 应物化可见")
            .center();
        cx.simulate_mouse_move(pointer, None, Default::default());
        pump_panel(cx);
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(3),
            "悬停 folder-row-2 应选中布局行 3"
        );
        let line_under_pointer = |cx: &mut VisualTestContext| -> Option<usize> {
            for i in 0..50usize {
                let folder: &'static str =
                    Box::leak(format!("recent-folder-row-{i}").into_boxed_str());
                if cx
                    .debug_bounds(folder)
                    .is_some_and(|b| b.contains(&pointer))
                {
                    return Some(i + 1);
                }
                let file: &'static str =
                    Box::leak(format!("recent-file-row-{i}").into_boxed_str());
                if cx.debug_bounds(file).is_some_and(|b| b.contains(&pointer)) {
                    return Some(52 + i);
                }
            }
            None
        };

        wheel_at(cx, pointer, 0.0, -120.0);
        let expected_mid = line_under_pointer(cx).expect("滚动后指针下应有可导航行");
        assert_ne!(expected_mid, 3, "滚轮后指针下应换成另一可导航行");
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(expected_mid),
            "静止指针滚动后 selected_line 应跟随指针下新行 {expected_mid}"
        );
        assert!(
            cx.debug_bounds("recent-folder-row-2")
                .is_none_or(|b| !b.contains(&pointer)),
            "旧 hover 行不再位于指针下"
        );

        // 滚到底：旧行滚出物化带，selected_line 跟随指针下末段行。
        wheel_at(cx, pointer, 0.0, -100_000.0);
        let expected_bottom = line_under_pointer(cx).expect("滚到底指针下应有可导航行");
        assert_ne!(expected_bottom, expected_mid, "滚到底指针下应换成另一行");
        assert!(
            cx.debug_bounds("recent-folder-row-2").is_none(),
            "旧选中行应已滚出物化带"
        );
        assert_eq!(
            cx.update(|_w, cx| panel.read(cx).selected_line()),
            Some(expected_bottom),
            "滚到底后 selected_line 应跟随指针下末段行 {expected_bottom}"
        );
        cx.simulate_keystrokes("escape");
        pump_panel(cx);
        assert!(
            cx.update(|_w, cx| app.read(cx).recent_panel.is_none()),
            "Esc 应关闭最近面板"
        );
    }
