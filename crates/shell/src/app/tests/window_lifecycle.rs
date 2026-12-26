    // ---------------------------------------------------------------------------
    // 窗口生命周期（C1b）：关主窗转正 / 托盘 / force quit / 全局钩子 / 会话计数
    // ---------------------------------------------------------------------------

    /// 清理 tray 全局原子 flag（测试串行；守卫 Drop 也清，防跨用例污染）。
    fn lif_clear_tray_globals() {
        tray::shutdown();
        tray::set_close_to_tray(false);
        tray::set_main_hwnd(0);
        tray::set_tray_icon_registered(false);
        let _ = tray::take_force_quit();
    }

    struct LifTrayGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl LifTrayGuard {
        fn new() -> Self {
            let lock = lock_tray_globals();
            lif_clear_tray_globals();
            Self { _lock: lock }
        }
    }

    impl Drop for LifTrayGuard {
        fn drop(&mut self) {
            // 清位仍持锁（字段 `_lock` 在 Drop 体之后才释放）。
            lif_clear_tray_globals();
        }
    }

    fn lif_temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("vuick-wl-{tag}-{}.txt", std::process::id()))
    }

    fn lif_window_handle(vcx: &VisualTestContext) -> gpui::AnyWindowHandle {
        <VisualTestContext as gpui::VisualContext>::window_handle(vcx)
    }

    fn lif_vcx(handle: gpui::AnyWindowHandle, cx: &TestAppContext) -> VisualTestContext {
        VisualTestContext::from_window(handle, cx)
    }

    fn lif_pump(cx: &TestAppContext, n: usize) {
        for _ in 0..n {
            cx.run_until_parked();
        }
    }

    /// 驱动帧刷新（含 refresh）以推进 prompt/异步任务；仅在没有已删窗口的
    /// `VisualTestContext::update` 依赖时调用（本函数只走 TestAppContext）。
    fn lif_settle(cx: &mut TestAppContext, n: usize) {
        for _ in 0..n {
            cx.run_until_parked();
            let _ = cx.refresh();
            cx.run_until_parked();
        }
    }

    fn lif_window_alive(cx: &TestAppContext, handle: gpui::AnyWindowHandle) -> bool {
        cx.windows()
            .iter()
            .any(|h| h.window_id() == handle.window_id())
    }

    fn lif_registry_len(cx: &TestAppContext) -> usize {
        cx.update(|cx| cx.global::<EditorAppRegistry>().windows.len())
    }

    fn lif_registry_role(cx: &TestAppContext, app: &Entity<EditorApp>) -> Option<WindowRole> {
        cx.update(|cx| {
            cx.global::<EditorAppRegistry>()
                .windows
                .iter()
                .find(|e| e.weak.entity_id() == app.entity_id())
                .map(|e| e.role)
        })
    }

    fn lif_detached_payload(
        editor: Entity<editor::CodeEditor>,
        file_path: Option<std::path::PathBuf>,
    ) -> DetachedTab {
        DetachedTab {
            editor,
            reader: MediaReader::None,
            md_wy: None,
            md_wy_vscroll: gpui::ScrollHandle::new(),
            md_wy_install: MdWyInstall::default(),
            epub_images: Default::default(),
            epub_notes: Default::default(),
            file_path,
            dirty: false,
            source_encoding: None,
            content: SharedString::default(),
            line_count: 1,
            char_count: 0,
            cursor_row: 0,
            cursor_col: 0,
            preview_on: false,
            preview_fullscreen: false,
            readonly_preview: false,
            loading_lock: false,
            edit_version: 0,
            reading_restore: None,
            md_restore_pending: None,
            live2_restore: None,
        }
    }

    fn lif_payload_in(cx: &mut gpui::App, file_path: std::path::PathBuf) -> DetachedTab {
        let editor = cx.new(|cx| editor::CodeEditor::new(cx));
        lif_detached_payload(editor, Some(file_path))
    }

    fn lif_open_primary(cx: &mut TestAppContext) -> (Entity<EditorApp>, gpui::AnyWindowHandle) {
        let (app, vcx) = add_app_zero_tabs(cx);
        let handle = lif_window_handle(vcx);
        (app, handle)
    }

    fn lif_open_detached(
        cx: &mut TestAppContext,
        file_path: Option<std::path::PathBuf>,
    ) -> (Entity<EditorApp>, gpui::AnyWindowHandle) {
        let holder: std::rc::Rc<std::cell::RefCell<Option<Entity<EditorApp>>>> =
            std::rc::Rc::default();
        let (_root, vcx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| editor::CodeEditor::new(cx));
            let payload = lif_detached_payload(editor, file_path);
            let app = cx.new(|cx| EditorApp::new_detached(window, cx, payload));
            *holder.borrow_mut() = Some(app.clone());
            ui::root::Root::new(app, window, cx)
        });
        let app = holder.borrow().clone().expect("独立窗口实体");
        let handle = lif_window_handle(vcx);
        (app, handle)
    }

    fn lif_open_media(cx: &mut TestAppContext) -> (Entity<EditorApp>, gpui::AnyWindowHandle) {
        let holder: std::rc::Rc<std::cell::RefCell<Option<Entity<EditorApp>>>> =
            std::rc::Rc::default();
        let (_root, vcx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| EditorApp::new_media_window(window, cx));
            *holder.borrow_mut() = Some(app.clone());
            ui::root::Root::new(app, window, cx)
        });
        let app = holder.borrow().clone().expect("媒体窗口实体");
        let handle = lif_window_handle(vcx);
        (app, handle)
    }

    /// 打开一个「命名且干净」的 .txt 选项卡，返回临时目录（调用方清理）。
    fn lif_open_clean_tab(
        app: &Entity<EditorApp>,
        handle: gpui::AnyWindowHandle,
        cx: &mut TestAppContext,
        tag: &str,
    ) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vuick-wl-tab-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("file.txt");
        std::fs::write(&txt, "内容\n").unwrap();
        let path = txt.to_string_lossy().into_owned();
        handle
            .update(cx, |_root, window, cx| {
                app.update(cx, |a, cx| a.open_file(&path, window, cx));
            })
            .unwrap();
        lif_settle(cx, 6);
        dir
    }

    struct LifGhostWindow;

    impl gpui::Render for LifGhostWindow {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    #[gpui::test]
    async fn window_lifecycle_primary_close_promotes_latest_detached_only(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let (det1, det1_handle) = lif_open_detached(cx, Some(lif_temp_path("det1")));
        let (det2, det2_handle) = lif_open_detached(cx, Some(lif_temp_path("det2")));
        lif_pump(cx, 3);
        assert_eq!(
            cx.update(|cx| cx.global::<EditorAppRegistry>().hooks_install_count),
            1,
            "多窗注册只安装一次全局窗口关闭/退出钩子"
        );
        assert_eq!(cx.update(|cx| primary.read(cx).role()), WindowRole::Primary);
        assert_eq!(cx.update(|cx| det1.read(cx).role()), WindowRole::Detached);
        assert_eq!(cx.update(|cx| det2.read(cx).role()), WindowRole::Detached);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(primary_cx.simulate_close(), "干净主窗应放行关闭");
        primary_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert!(!lif_window_alive(cx, primary_handle), "主窗口应已移除");
        assert!(lif_window_alive(cx, det1_handle), "较早独立窗口应继续存活");
        assert!(lif_window_alive(cx, det2_handle), "最新独立窗口应继续存活");
        assert_eq!(
            cx.update(|cx| det1.read(cx).role()),
            WindowRole::Detached,
            "较早独立窗口不得转正"
        );
        assert_eq!(
            cx.update(|cx| det2.read(cx).role()),
            WindowRole::Primary,
            "最新独立窗口应转正为 Primary"
        );
        assert_eq!(lif_registry_role(cx, &det1), Some(WindowRole::Detached));
        assert_eq!(lif_registry_role(cx, &det2), Some(WindowRole::Primary));
        assert_eq!(lif_registry_len(cx), 2, "主窗口注册表条目应清理");
        assert_eq!(
            cx.update(|cx| cx.global::<EditorAppRegistry>().hooks_install_count),
            1,
            "转正/关窗不重复安装全局钩子"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_primary_close_with_only_media_does_not_promote(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        let (media, media_handle) = lif_open_media(cx);
        lif_pump(cx, 3);
        // 仅 Windows 有托盘实现（非 Windows shutdown 为 no-op，不布托盘态）。
        #[cfg(windows)]
        tray::set_close_to_tray(false);
        #[cfg(windows)]
        tray::set_main_hwnd(999);
        #[cfg(windows)]
        tray::set_tray_icon_registered(true);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(primary_cx.simulate_close(), "干净主窗应放行关闭");
        primary_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert!(lif_window_alive(cx, media_handle), "Media 窗口应继续存活");
        assert_eq!(
            cx.update(|cx| media.read(cx).role()),
            WindowRole::Media,
            "Media 绝不得被转正为 Primary"
        );
        assert_eq!(lif_registry_len(cx), 1, "仅剩 Media 条目");
        assert!(
            cx.update(|cx| {
                cx.global::<EditorAppRegistry>()
                    .windows
                    .iter()
                    .all(|e| e.role == WindowRole::Media)
            }),
            "不得存在 Primary/Detached 活跃条目"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            1,
            "主窗关闭前保存会话一次"
        );
        tray::set_close_to_tray(true);
        assert!(
            !tray::should_close_to_tray(),
            "无 Primary/Detached 时应 shutdown 托盘（清 HWND/图标）"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_restore_ignores_media_and_self_promotes_detached(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (media, media_handle) = lif_open_media(cx);
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("restore-self")));
        lif_pump(cx, 3);
        let baseline = cx.update(|cx| det.read(cx).model.borrow().session_flush_calls);
        let payload = cx
            .update(|cx| det.update(cx, |a, _| a.take_tab_payload(0)))
            .expect("独立窗口应有选项卡");
        let outcome = det_handle
            .update(cx, |_root, window, cx| {
                det.update(cx, |a, cx| {
                    a.restore_tab_to_primary(payload, window, cx)
                })
            })
            .unwrap();
        assert_eq!(
            outcome,
            super::tab_drag::RestoreOutcome::RetainedInSelf,
            "无 Primary 时 Detached 原地自转正并保留窗口"
        );
        lif_pump(cx, 3);
        assert!(lif_window_alive(cx, det_handle), "自转正不应销毁本窗口");
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Primary,
            "Detached 应自转正为 Primary"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().status.to_string()),
            "已还原到主窗口",
            "自转正状态提示应为还原到主窗口，而非拆分为独立窗口"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().tabs.len()),
            1,
            "选项卡应原地保留"
        );
        assert_eq!(
            cx.update(|cx| media.read(cx).model.borrow().tabs.len()),
            0,
            "Media 不得被选为主窗口接收选项卡"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().session_flush_calls),
            baseline + 1,
            "转正应触发一次会话 flush（adopt 在 Detached 角色下被门控跳过，不双计数）"
        );
        assert_eq!(lif_registry_role(cx, &det), Some(WindowRole::Primary));
        assert_eq!(lif_registry_role(cx, &media), Some(WindowRole::Media));
        assert!(lif_window_alive(cx, media_handle));
    }

    #[gpui::test]
    async fn window_lifecycle_release_does_not_remove_self_promoted_window(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("release-self")));
        lif_pump(cx, 3);
        let baseline = cx.update(|cx| det.read(cx).model.borrow().session_flush_calls);
        det_handle
            .update(cx, |_root, window, cx| {
                det.update(cx, |a, cx| {
                    a.model.borrow_mut().tab_dragging = Some(0);
                    a.release_tab_drag_outside(
                        window,
                        gpui::Point::new(px(20.), px(20.)),
                        cx,
                    );
                });
            })
            .unwrap();
        lif_pump(cx, 3);
        assert!(
            lif_window_alive(cx, det_handle),
            "RetainedInSelf 分支不得 remove_window（窗口应留存并转正）"
        );
        assert_eq!(cx.update(|cx| det.read(cx).role()), WindowRole::Primary);
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().tabs.len()),
            1,
            "选项卡应原地保留"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().tab_dragging),
            None
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().session_flush_calls),
            baseline + 1
        );
    }

    #[gpui::test]
    async fn window_lifecycle_media_restore_without_primary_stays_media_and_retains(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (media, media_handle) = lif_open_media(cx);
        lif_pump(cx, 2);
        let payload = cx.update(|cx| lif_payload_in(cx, lif_temp_path("media-restore")));
        let outcome = media_handle
            .update(cx, |_root, window, cx| {
                media.update(cx, |a, cx| {
                    a.restore_tab_to_primary(payload, window, cx)
                })
            })
            .unwrap();
        assert_eq!(
            outcome,
            super::tab_drag::RestoreOutcome::RetainedInSelf,
            "Media 无主窗时防御性原地保留选项卡"
        );
        lif_pump(cx, 2);
        assert!(lif_window_alive(cx, media_handle));
        assert_eq!(
            cx.update(|cx| media.read(cx).role()),
            WindowRole::Media,
            "Media 不得自转正"
        );
        assert_eq!(
            cx.update(|cx| media.read(cx).model.borrow().tabs.len()),
            1,
            "选项卡防御性保留在 Media 窗口"
        );
        assert_eq!(
            cx.update(|cx| media.read(cx).model.borrow().session_flush_calls),
            0,
            "Media adopt 不得触发会话 flush"
        );
        assert_eq!(lif_registry_role(cx, &media), Some(WindowRole::Media));
    }

    #[gpui::test]
    async fn window_lifecycle_promote_installs_primary_duties(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("promote-duties")));
        cx.update(|cx| {
            det.update(cx, |a, _| a.model.borrow_mut().main_window_size = None)
        });
        cx.simulate_window_resize(det_handle, gpui::size(px(1100.), px(700.)));
        lif_pump(cx, 2);
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().main_window_size),
            None,
            "转正前独立窗口不记录主窗尺寸"
        );
        let mut det_cx = lif_vcx(det_handle, cx);
        assert!(
            !det_cx.simulate_close(),
            "转正前独立窗口无 should_close 钩子"
        );

        det_handle
            .update(cx, |_root, window, cx| {
                det.update(cx, |a, cx| a.promote_to_primary(window, cx));
            })
            .unwrap();
        assert_eq!(cx.update(|cx| det.read(cx).role()), WindowRole::Primary);
        assert_eq!(lif_registry_role(cx, &det), Some(WindowRole::Primary));
        assert_eq!(
            cx.update(|cx| cx.global::<EditorAppRegistry>().hooks_install_count),
            1,
            "转正不重复安装全局钩子"
        );
        cx.simulate_window_resize(det_handle, gpui::size(px(1280.), px(800.)));
        lif_pump(cx, 2);
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().main_window_size),
            Some(gpui::size(px(1280.), px(800.))),
            "转正后应安装主窗 bounds 记录"
        );
        assert!(
            det_cx.simulate_close(),
            "转正后应安装 should_close 钩子（干净窗放行）"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_promote_preserves_global_close_to_tray_preference(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("tray-pref")));
        lif_pump(cx, 2);
        cx.update(|cx| {
            det.update(cx, |a, _| a.model.borrow_mut().close_to_tray = false)
        });
        // 全局开关已被主窗/菜单更新为 true；独立窗口 model 副本是陈旧 false。
        tray::set_close_to_tray(true);
        tray::set_main_hwnd(12345);
        tray::set_tray_icon_registered(true);
        assert!(
            tray::should_close_to_tray(),
            "前置：全局开关 + HWND + 图标 → 应关闭到托盘"
        );

        det_handle
            .update(cx, |_root, window, cx| {
                det.update(cx, |a, cx| a.promote_to_primary(window, cx));
            })
            .unwrap();
        assert!(
            tray::close_to_tray_enabled(),
            "转正不得用旧独立窗口 model 覆盖全局较新开关"
        );
        assert!(
            cx.update(|cx| det.read(cx).model.borrow().close_to_tray),
            "全局开关应回写新主窗 model"
        );
        assert!(tray::should_close_to_tray(), "转正后托盘开关仍有效");
    }

    #[gpui::test]
    async fn window_lifecycle_promote_flushes_session_of_new_primary(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (_primary, primary_handle) = lif_open_primary(cx);
        lif_pump(cx, 2);
        let file = lif_temp_path("session-new-primary");
        let (det, det_handle) = lif_open_detached(cx, Some(file.clone()));
        lif_pump(cx, 2);
        cx.update(|cx| {
            det.update(cx, |a, _| {
                let mut m = a.model.borrow_mut();
                m.session_slot_hashes.insert("t0".into(), 0xdead);
                m.session_last_manifest_digest = Some(0xbeef);
            });
        });
        let baseline = cx.update(|cx| det.read(cx).model.borrow().session_flush_calls);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(primary_cx.simulate_close());
        primary_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert_eq!(cx.update(|cx| det.read(cx).role()), WindowRole::Primary);
        let (hashes_empty, digest_none, flush_calls) = cx.update(|cx| {
            let m = det.read(cx).model.borrow();
            (
                m.session_slot_hashes.is_empty(),
                m.session_last_manifest_digest.is_none(),
                m.session_flush_calls,
            )
        });
        assert!(hashes_empty, "转正应清旧槽位指纹");
        assert!(digest_none, "转正应清旧清单指纹");
        assert_eq!(flush_calls, baseline + 1, "转正应触发一次会话 flush");

        // 显式保存到临时目录，确认新主窗清单反映其选项卡。
        let sess_dir = std::env::temp_dir().join(format!(
            "vuick-wl-session-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&sess_dir);
        std::fs::create_dir_all(&sess_dir).unwrap();
        let wrote = det_handle
            .update(cx, |_root, _window, cx| {
                det.update(cx, |app, cx| {
                    crate::app::save_session_to(app, &sess_dir, cx)
                })
            })
            .unwrap();
        assert!(wrote, "显式保存会话应成功");
        let manifest = session_store::read_manifest(&sess_dir).expect("应写出清单");
        assert_eq!(
            manifest.tabs,
            vec![session_store::SessionTab::File { path: file }],
            "新主窗清单应只含其文件选项卡"
        );
        let _ = std::fs::remove_dir_all(&sess_dir);
    }

    #[gpui::test]
    async fn window_lifecycle_dirty_primary_confirm_closes_only_window(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let dir = lif_open_clean_tab(&primary, primary_handle, cx, "dirty-primary");
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("dirty-det")));
        lif_pump(cx, 2);
        cx.update(|cx| {
            primary.update(cx, |a, _| {
                a.model.borrow_mut().tabs[0].payload.dirty = true;
            });
        });

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(!primary_cx.simulate_close(), "脏主窗应拦截关闭");
        assert!(
            cx.update(|cx| primary.read(cx).window_close_pending),
            "应置位关窗确认重入守卫"
        );
        lif_settle(cx, 2);
        assert!(primary_cx.has_pending_prompt(), "应弹未保存确认框");
        primary_cx.simulate_prompt_answer("Cancel");
        lif_settle(cx, 6);
        assert!(
            !cx.update(|cx| primary.read(cx).window_close_pending),
            "取消应复位守卫"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).model.borrow().tabs.len()),
            1,
            "取消应保留 tab"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            0,
            "取消不应保存会话"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "取消不得转正独立窗口"
        );
        assert!(lif_window_alive(cx, primary_handle));
        assert!(lif_window_alive(cx, det_handle));

        // 再次关闭并答「不保存」→ 确认流尾仅移除主窗，独立窗由 reconcile 转正。
        assert!(!primary_cx.simulate_close());
        lif_settle(cx, 2);
        assert!(primary_cx.has_pending_prompt());
        primary_cx.simulate_prompt_answer("不保存");
        lif_settle(cx, 8);
        assert!(!lif_window_alive(cx, primary_handle), "主窗应已移除");
        assert!(lif_window_alive(cx, det_handle), "独立窗应保留");
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Primary,
            "主窗关闭后独立窗应转正"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            1,
            "确认流尾应保存会话一次"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).quit_requests),
            0,
            "普通关窗不得请求整应用 quit"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).model.borrow().tabs.len()),
            0,
            "「不保存」后脏 tab 应移除"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_lifecycle_force_quit_while_close_pending_preserves_force_mode(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let dir = lif_open_clean_tab(&primary, primary_handle, cx, "force-pending");
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("force-pending-det")));
        lif_pump(cx, 2);
        cx.update(|cx| {
            primary.update(cx, |a, _| {
                a.model.borrow_mut().tabs[0].payload.dirty = true;
            });
        });

        // 普通关窗先触发确认流（确认框在途）。
        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(!primary_cx.simulate_close(), "脏主窗应进入确认流");
        assert!(cx.update(|cx| primary.read(cx).window_close_pending));
        assert!(!cx.update(|cx| primary.read(cx).window_close_force_quit));
        lif_settle(cx, 2);
        assert!(primary_cx.has_pending_prompt(), "应弹未保存确认框");

        // 确认流在途时收到托盘 force quit，再触发一次关窗：必须保留 force 模式。
        tray::request_quit();
        assert!(
            !primary_cx.simulate_close(),
            "force quit 在确认流在途时仍应拦截"
        );
        assert!(!tray::take_force_quit(), "FORCE_QUIT 应已消费");
        assert!(
            cx.update(|cx| primary.read(cx).window_close_force_quit),
            "确认流在途分支必须补置 force 模式"
        );

        primary_cx.simulate_prompt_answer("不保存");
        lif_settle(cx, 8);

        assert!(lif_window_alive(cx, primary_handle), "force quit 不得 remove 主窗");
        assert!(lif_window_alive(cx, det_handle));
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "force quit 确认流尾不得转正独立窗"
        );
        let (pending, force, tabs, quit_requests, save_count) = cx.update(|cx| {
            let a = primary.read(cx);
            (
                a.window_close_pending,
                a.window_close_force_quit,
                a.model.borrow().tabs.len(),
                a.quit_requests,
                a.close_session_save_count,
            )
        });
        assert!(!pending && !force, "确认流结束应复位守卫与 force 模式");
        assert_eq!(tabs, 0, "「不保存」后脏 tab 应移除");
        assert_eq!(quit_requests, 1, "应请求整应用退出一次");
        assert_eq!(save_count, 1, "退出前应保存会话一次");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_lifecycle_restore_skips_pending_primary_and_retains_tab(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, _primary_handle) = lif_open_primary(cx);
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("restore-pending")));
        lif_pump(cx, 3);
        cx.update(|cx| {
            primary.update(cx, |a, _| {
                a.window_close_pending = true;
            });
        });
        let payload = cx
            .update(|cx| det.update(cx, |a, _| a.take_tab_payload(0)))
            .expect("独立窗口应有选项卡");
        let outcome = det_handle
            .update(cx, |_root, window, cx| {
                det.update(cx, |a, cx| {
                    a.restore_tab_to_primary(payload, window, cx)
                })
            })
            .unwrap();
        assert_eq!(
            outcome,
            super::tab_drag::RestoreOutcome::RetainedInSelf,
            "确认框在途的主窗不得接收选项卡；应原地保留"
        );
        lif_pump(cx, 3);
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "存在存活主窗（仅 pending 被跳过）时不得自转正造成双 Primary"
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).model.borrow().tabs.len()),
            1,
            "选项卡应保留在独立窗口，不丢"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).model.borrow().tabs.len()),
            0,
            "pending 主窗不得接收选项卡"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_force_quit_clean_quits_whole_app_without_closing_window(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let dir = lif_open_clean_tab(&primary, primary_handle, cx, "force-clean");
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("force-clean-det")));
        lif_pump(cx, 2);

        // 先置 FORCE_QUIT（此时 HWND=0，不投递真实 WM_CLOSE），再布置托盘态。
        tray::request_quit();
        #[cfg(windows)]
        tray::set_close_to_tray(true);
        #[cfg(windows)]
        tray::set_main_hwnd(999);
        #[cfg(windows)]
        tray::set_tray_icon_registered(true);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(
            !primary_cx.simulate_close(),
            "force quit 应拦截单窗关闭并请求整应用退出"
        );
        assert!(!tray::take_force_quit(), "force quit 标记应已消费");
        assert!(
            lif_window_alive(cx, primary_handle),
            "force quit 不得 remove 主窗"
        );
        assert!(lif_window_alive(cx, det_handle));
        assert_eq!(
            cx.update(|cx| primary.read(cx).role()),
            WindowRole::Primary
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "force quit 不得转正独立窗"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).quit_requests),
            1,
            "应请求整应用退出一次"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            1,
            "退出前应保存会话一次"
        );
        assert!(
            !tray::should_close_to_tray(),
            "force quit 应 shutdown 托盘（清 HWND/图标）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_lifecycle_force_quit_dirty_confirms_then_quits_without_promoting(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let dir = lif_open_clean_tab(&primary, primary_handle, cx, "force-dirty");
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("force-dirty-det")));
        lif_pump(cx, 2);
        cx.update(|cx| {
            primary.update(cx, |a, _| {
                a.model.borrow_mut().tabs[0].payload.dirty = true;
            });
        });

        tray::request_quit();
        #[cfg(windows)]
        tray::set_close_to_tray(true);
        #[cfg(windows)]
        tray::set_main_hwnd(999);
        #[cfg(windows)]
        tray::set_tray_icon_registered(true);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(
            !primary_cx.simulate_close(),
            "force quit 脏窗应拦截并进入确认流"
        );
        assert!(cx.update(|cx| primary.read(cx).window_close_pending));
        assert!(
            cx.update(|cx| primary.read(cx).window_close_force_quit),
            "应记录 force_quit 模式"
        );
        lif_settle(cx, 2);
        assert!(primary_cx.has_pending_prompt(), "应弹未保存确认框");
        primary_cx.simulate_prompt_answer("不保存");
        lif_settle(cx, 8);

        assert!(
            lif_window_alive(cx, primary_handle),
            "force quit 确认后不 remove 窗口（走整应用 quit）"
        );
        assert!(lif_window_alive(cx, det_handle));
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "force quit 确认流不得转正独立窗"
        );
        let (pending, force, tabs, quit_requests, save_count) = cx.update(|cx| {
            let a = primary.read(cx);
            (
                a.window_close_pending,
                a.window_close_force_quit,
                a.model.borrow().tabs.len(),
                a.quit_requests,
                a.close_session_save_count,
            )
        });
        assert!(!pending && !force, "确认流结束应复位守卫与 force 模式");
        assert_eq!(tabs, 0, "「不保存」后脏 tab 应移除");
        assert_eq!(quit_requests, 1, "应请求整应用退出一次");
        assert_eq!(save_count, 1, "退出前应保存会话一次");
        assert!(
            !tray::should_close_to_tray(),
            "force quit 尾应 shutdown 托盘（清 HWND/图标）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    async fn window_lifecycle_detached_close_cleans_registry_without_promoting(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        let (det, det_handle) = lif_open_detached(cx, Some(lif_temp_path("detached-close")));
        lif_pump(cx, 3);
        assert_eq!(lif_registry_len(cx), 2);

        // 独立窗口无 should_close 钩子：原生关闭等价 remove_window（触发全局 on_window_closed）。
        det_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert!(!lif_window_alive(cx, det_handle), "独立窗口应已移除");
        assert!(lif_window_alive(cx, primary_handle), "主窗口应保持");
        assert_eq!(
            cx.update(|cx| primary.read(cx).role()),
            WindowRole::Primary
        );
        assert_eq!(
            cx.update(|cx| det.read(cx).role()),
            WindowRole::Detached,
            "被关独立窗角色不变"
        );
        assert_eq!(lif_registry_len(cx), 1, "独立窗口注册表条目应清理");
        assert_eq!(lif_registry_role(cx, &det), None);
        assert_eq!(lif_registry_role(cx, &primary), Some(WindowRole::Primary));
        assert_eq!(
            cx.update(|cx| primary.read(cx).quit_requests),
            0,
            "关闭独立窗不得请求整应用 quit"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_last_window_close_cleans_all_and_shuts_tray(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        lif_pump(cx, 2);
        // close_to_tray=false 以走真关窗路径；置有效 HWND/图标验证 shutdown 清位。
        #[cfg(windows)]
        tray::set_close_to_tray(false);
        #[cfg(windows)]
        tray::set_main_hwnd(999);
        #[cfg(windows)]
        tray::set_tray_icon_registered(true);
        assert_eq!(lif_registry_len(cx), 1);

        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(primary_cx.simulate_close(), "最后干净主窗应放行关闭");
        primary_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert_eq!(lif_registry_len(cx), 0, "最后窗口注册表条目应清理");
        assert!(cx.windows().is_empty(), "全部窗口应已移除");
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            1
        );
        tray::set_close_to_tray(true);
        assert!(
            !tray::should_close_to_tray(),
            "最后窗口关闭应 shutdown 托盘（清 HWND/图标）"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_ghost_window_close_early_exits_without_reconcile_or_tray_shutdown(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        lif_pump(cx, 2);
        let ghost = cx.open_window(gpui::size(px(200.), px(200.)), |_window, _cx| {
            LifGhostWindow
        });
        let ghost_handle: gpui::AnyWindowHandle = ghost.into();
        lif_pump(cx, 2);
        let before = cx.update(|cx| cx.global::<EditorAppRegistry>().reconcile_calls);
        tray::set_close_to_tray(true);
        tray::set_main_hwnd(999);
        tray::set_tray_icon_registered(true);
        assert!(tray::should_close_to_tray(), "前置：托盘状态有效");

        ghost_handle
            .update(cx, |_root, window, _| window.remove_window())
            .unwrap();
        lif_pump(cx, 4);

        assert!(!lif_window_alive(cx, ghost_handle));
        assert!(lif_window_alive(cx, primary_handle));
        assert_eq!(
            cx.update(|cx| cx.global::<EditorAppRegistry>().reconcile_calls),
            before,
            "ghost/未知 WindowId 关闭不得触发 reconcile"
        );
        assert_eq!(lif_registry_len(cx), 1, "注册表仅保留主窗口");
        assert_eq!(
            cx.update(|cx| primary.read(cx).role()),
            WindowRole::Primary,
            "主窗不得被误改动"
        );
        assert!(
            tray::should_close_to_tray(),
            "ghost 窗口关闭不得 shutdown 托盘"
        );
    }

    #[gpui::test]
    async fn window_lifecycle_clean_primary_close_saves_session_before_allow(
        cx: &mut TestAppContext,
    ) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (primary, primary_handle) = lif_open_primary(cx);
        cx.simulate_window_resize(primary_handle, gpui::size(px(980.), px(720.)));
        lif_pump(cx, 2);
        let dir = lif_open_clean_tab(&primary, primary_handle, cx, "clean-save");
        let mut primary_cx = lif_vcx(primary_handle, cx);
        assert!(primary_cx.simulate_close(), "干净命名 tab 主窗应放行");
        assert_eq!(
            cx.update(|cx| primary.read(cx).close_session_save_count),
            1,
            "放行前应保存会话一次"
        );
        assert_eq!(
            cx.update(|cx| primary.read(cx).quit_requests),
            0,
            "普通关窗不得请求整应用 quit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
