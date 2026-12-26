    /// 关窗确认（`on_window_should_close` 拦截）headless 测试：
    /// - 用例 A：唯一 tab 是「命名且干净」→ 模拟点 ×（`simulate_close`）返回 true
    ///   （放行真正关闭；托盘分支默认关闭不受影响）。
    /// - 用例 B（判别式）：把命名 tab 置脏 → `simulate_close` 返回 false（窗口保持）+
    ///   置位重入守卫 + 逐 tab 确认流弹「未保存的更改」原生确认框；再答「不保存」→
    ///   确认流执行完成、守卫复位、tab 已移除。随后退出路径（`tray::shutdown`/`cx.quit`）
    ///   在 headless 平台为 no-op，本用例断言到「流完成 + 守卫复位 + tab 已关」，退出路径
    ///   的真机制依赖真机（见报告遗留风险）。
    /// - 重入：确认流在途时再次 `simulate_close` → 仍返回 false、不重复弹第二个确认框。
    ///
    /// 判别力（K201）：若把脏检查从钩子里去掉 → 用例 B 的 `simulate_close()` 直接返回
    /// true → 红。

    /// 打开一个「命名且干净」的 .txt 文本选项卡（零选项卡启动，唯一 tab）。
    /// 返回临时目录（调用方结束后清理）。
    fn open_named_clean_tab(
        app: &Entity<EditorApp>,
        v: &mut VisualTestContext,
        tag: &str,
    ) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vuick-close-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("file.txt");
        std::fs::write(&txt, "原始内容\n第二行\n").unwrap();
        // 打开 .txt（非媒体 → 文本 tab）→ 命名且干净（file_path 有、dirty=false）。
        let path = txt.to_str().unwrap().to_string();
        v.update(|window, cx| {
            app.update(cx, |a, cx| a.open_file(&path, window, cx));
        });
        settle_frames(v, 6);
        dir
    }

    #[gpui::test]
    async fn window_close_clean_tab_allows_close(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (app, cx) = add_app_zero_tabs(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        let dir = open_named_clean_tab(&app, cx, "clean");
        // 唯一命名干净 tab → 无需确认 → 模拟点 × 应放行（true）。
        let (len, path_ok, dirty) = cx.update(|_w, cx| {
            let a = app.read(cx);
            let t = &a.model.borrow().tabs[0].payload;
            (a.model.borrow().tabs.len(), t.file_path.is_some(), t.dirty)
        });
        assert_eq!(len, 1, "应只有 1 个命名 tab");
        assert!(path_ok && !dirty, "预置：命名且干净");
        let closed = cx.simulate_close();
        assert!(closed, "干净命名 tab：点 × 应直接放行关闭（true）");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_close_dirty_tab_confirms_then_closes(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (app, cx) = add_app_zero_tabs(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        let dir = open_named_clean_tab(&app, cx, "dirty");
        // 置脏：模拟「有未落盘修改」（口径同 close_tab 判定 `payload.dirty`）。
        let tab_id =
            cx.update(|_w, cx| app.read(cx).model.borrow().tabs[0].payload.editor.entity_id());
        cx.update(|_w, cx| {
            app.update(cx, |a, _cx| {
                let i = a
                    .model
                    .borrow()
                    .tabs
                    .iter()
                    .position(|t| t.payload.editor.entity_id() == tab_id)
                    .unwrap();
                a.model.borrow_mut().tabs[i].payload.dirty = true;
            });
        });
        // 模拟点 ×：脏 tab → 应返回 false（保持窗口）+ 置位重入守卫。
        let closed = cx.simulate_close();
        assert!(!closed, "脏 tab：点 × 应保持窗口（返回 false）");
        let guard_on = cx.update(|_w, cx| app.read(cx).window_close_pending);
        assert!(guard_on, "关窗确认流应已置位重入守卫");
        // 泵确认流（同一回调内 spawn）→ 应弹「未保存的更改」确认框。
        settle_frames(cx, 2);
        assert!(
            cx.has_pending_prompt(),
            "关窗确认流应弹「未保存的更改」原生确认框"
        );
        // 重入：确认流在途再次模拟点 × → 仍返回 false、不重复弹第二个确认框。
        let closed2 = cx.simulate_close();
        assert!(!closed2, "重入点 ×：仍应保持窗口（返回 false）");
        // 答「不保存」→ 确认流执行完成：tab 移除、守卫复位（headless 可观测的终点）。
        cx.simulate_prompt_answer("不保存");
        settle_frames(cx, 8);
        // 普通关窗确认尾仅移除本窗口（主窗被删，VisualTestContext::update 会 unwrap
        // panic → 经 TestAppContext 读实体状态）。
        let (guard_off, tabs) = cx.cx.update(|cx| {
            let a = app.read(cx);
            (a.window_close_pending, a.model.borrow().tabs.len())
        });
        assert!(!guard_off, "确认流结束应复位重入守卫");
        assert_eq!(tabs, 0, "「不保存」→ 脏 tab 应被移除");
        assert!(!cx.has_pending_prompt(), "确认框已应答");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_close_cancel_keeps_window(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (app, cx) = add_app_zero_tabs(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        let dir = open_named_clean_tab(&app, cx, "cancel");
        let _tab_id =
            cx.update(|_w, cx| app.read(cx).model.borrow().tabs[0].payload.editor.entity_id());
        cx.update(|_w, cx| {
            app.update(cx, |a, _cx| {
                a.model.borrow_mut().tabs[0].payload.dirty = true;
            });
        });
        let closed = cx.simulate_close();
        assert!(!closed, "脏 tab：点 × 应保持窗口");
        settle_frames(cx, 2);
        assert!(cx.has_pending_prompt(), "应弹确认框");
        // 答「Cancel」→ 中止关窗：tab 保持打开 + 守卫复位（窗口保持、可再点 ×）。
        cx.simulate_prompt_answer("Cancel");
        settle_frames(cx, 8);
        let (guard_off, tabs) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.window_close_pending, a.model.borrow().tabs.len())
        });
        assert!(!guard_off, "取消后应复位守卫（窗口保持、可再触发）");
        assert_eq!(tabs, 1, "取消 → tab 应保持打开");
        let still_need_confirm = cx.update(|_w, cx| {
            let a = app.read(cx);
            a.has_tabs_needing_confirm()
        });
        assert!(still_need_confirm, "取消后 tab 仍为需确认态（未关窗口）");
        let _ = std::fs::remove_dir_all(&dir);
    }
