
    // Linux 自绘标题栏（拖拽移窗 + 三钮 + 双击最大化 + 关窗确认流跨平台）headless 测试。
    // 全在本平台（Windows）跑：Linux 门内代码用 `cfg!(target_os = "linux")` **运行时常量**
    // 门控 → 两分支都编译、本机可测状态机/探针/确认流；真实平台调用
    // （start_window_move / minimize / zoom）被 `cfg!(test)` 编译掉（test platform 均为
    // `unimplemented!()`），入 if cfg!(test) 分支断言探针 / 状态机。

    /// canary：验证 Linux 三钮生产接线的前提——`ui::icon_button`（带 `hover_fill` 弹簧
    /// 包装 + `pressed` 按压态 + `native` 命中区）上的 **`on_mouse_down(Left)` 回调必达**
    /// （`simulate_click` = down+up，动作在按下触发）。
    ///
    /// 背景：本 repo 的 gpui 点击合成**不因 on_mouse_down 而压制 on_click**（div.rs
    /// `pending_mouse_down` 无条件记录 → mouse_up 统一放行），裸 div 上 on_mouse_down +
    /// on_click 可并用；但 `hover_fill`（`hoverable` → `with_spring` 弹簧包装）时 on_click
    /// 合成不再触发（headless 实测，含 real 平台同样术理）→ 三钮改走 on_mouse_down。
    /// 本 canary 直接复用生产同构的 icon_button + hover_fill + pressed + native +
    /// on_mouse_down(cx.listener)，点按应触发监听（计数==1）。
    struct DualHandlerHarness {
        presses: std::rc::Rc<std::cell::Cell<usize>>,
    }
    impl gpui::Render for DualHandlerHarness {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let btn = ui::icon_button("dual-native-btn", IconName::WindowMinimize)
                .wh(40., 32.)
                .hover_fill(Some(gpui::hsla(0.5, 0.5, 0.5, 0.3)))
                .pressed(Some(gpui::hsla(0.5, 0.5, 0.5, 0.5)))
                .native(gpui::WindowControlArea::Min)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this: &mut DualHandlerHarness, _ev, _w, _cx| {
                        this.presses.set(this.presses.get() + 1);
                    }),
                )
                .build(window, cx);
            div().size(px(400.)).child(
                div().absolute().left(px(140.)).top(px(20.)).child(btn),
            )
        }
    }

    #[gpui::test]
    async fn canary_mouse_down_fires_with_hover_fill(cx: &mut TestAppContext) {
        let presses = std::rc::Rc::new(std::cell::Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let presses = presses.clone();
            move |_, _| DualHandlerHarness { presses }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let native = cx
            .debug_bounds("dual-native-btn")
            .expect("应渲染 dual-native-btn（icon_button + hover_fill + pressed + native）");
        cx.simulate_click(native.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            presses.get(),
            1,
            "icon_button hover_fill + pressed + native 上的 on_mouse_down 应随点按触发一次"
        );
    }

    /// 拖拽 armed 状态机（`#title-drag`，照 zed platform_title_bar）：
    /// 左键按下（单击）→ armed=true；移动（按压中）→ 消费并复位（`start_window_move`
    /// 被 `cfg!(test)` 跳过，不真调）；再次按下 → armed=true；松开 → false。
    #[gpui::test]
    async fn title_drag_armed_state_machine(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        let drag = cx.debug_bounds("title-drag").expect("应渲染 title-drag 拖拽区");
        let p = drag.center();
        let read_armed = |cx: &mut gpui::VisualTestContext| -> bool {
            cx.update(|_w, cx| {
                let handle = app.read(cx).linux_title_drag_probe.borrow().clone();
                let armed = handle.expect("标题栏渲染后拖拽 armed 探针应挂上");
                *armed.read(cx)
            })
        };
        // 左键按下（单击）→ armed=true
        cx.simulate_mouse_down(p, MouseButton::Left, Default::default());
        cx.run_until_parked();
        assert!(read_armed(cx), "按下拖拽区 → armed=true");
        // 移动（按住左键）→ armed 消费并复位（start_window_move 不真调，headless 只断状态机）
        cx.simulate_mouse_move(p, Some(MouseButton::Left), Default::default());
        cx.run_until_parked();
        assert!(!read_armed(cx), "移动消费 armed → 复位 false（start_window_move 不真调）");
        // 再次按下 → armed=true；松开 → false
        cx.simulate_mouse_down(p, MouseButton::Left, Default::default());
        cx.run_until_parked();
        assert!(read_armed(cx), "再次按下 → armed=true");
        cx.simulate_mouse_up(p, MouseButton::Left, Default::default());
        cx.run_until_parked();
        assert!(!read_armed(cx), "松开 → armed=false");
    }

    /// Linux 自绘三钮：Min/Max 点击（`cfg!(test)`）写 `linux_title_ctrl_probe`
    /// （不真调 test platform 的 `unimplemented!()` minimize/zoom）。
    #[gpui::test]
    async fn linux_title_ctrl_min_max_set_probe(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        for (id, kind) in [
            ("title-minimize", WinCtrlKind::Minimize),
            ("title-maximize", WinCtrlKind::Maximize),
        ] {
            // 每次先清探针（互不残留）。
            cx.update(|_w, cx| {
                *app.read(cx).linux_title_ctrl_probe.borrow_mut() = None;
            });
            let btn = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("应渲染 {id}"));
            cx.simulate_click(btn.center(), Default::default());
            cx.run_until_parked();
            let probe = cx.update(|_w, cx| app.read(cx).linux_title_ctrl_probe.borrow().clone());
            assert!(
                matches!(probe, Some(k) if k == kind),
                "点击 {id} 应把探针写为所点 kind"
            );
        }
    }

    /// Linux 自绘 Close 钮（脏 tab）：点击应走真实关窗确认流（`close_needs_no_confirm`）→
    /// `window_close_pending` 置位 + spawn 逐 tab 确认流（`has_pending_prompt`）；答
    /// 「Cancel」→ 中止关窗、tab 保持、守卫复位。
    #[gpui::test]
    async fn linux_title_ctrl_close_runs_confirmation(cx: &mut TestAppContext) {
        init_test(cx);
        let _tray = LifTrayGuard::new();
        let (app, cx) = add_app_zero_tabs(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        // 打开命名 .txt 并置脏（口径同 close_tab：file_path 有 + dirty）。
        let dir = std::env::temp_dir().join(format!(
            "vuick-linux-title-close-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("file.txt");
        std::fs::write(&txt, "原始内容\n").unwrap();
        let path = txt.to_str().unwrap().to_string();
        cx.update(|window, cx| {
            app.update(cx, |a, cx| a.open_file(&path, window, cx));
        });
        settle_frames(cx, 6);
        cx.update(|_w, cx| {
            app.update(cx, |a, _cx| {
                a.model.borrow_mut().tabs[0].payload.dirty = true;
            });
        });
        // 点自绘 Close 钮 → 确认流被拉起（不真退出）。
        let close_btn = cx
            .debug_bounds("title-close")
            .expect("应渲染 title-close");
        cx.simulate_click(close_btn.center(), Default::default());
        settle_frames(cx, 2);
        assert!(
            cx.has_pending_prompt(),
            "Close 钮（脏 tab）应拉起「未保存的更改」原生确认框"
        );
        let guard_on = cx.update(|_w, cx| app.read(cx).window_close_pending);
        assert!(guard_on, "确认流应置位重入守卫");
        // 答「Cancel」→ 中止关窗：tab 保持、守卫复位（窗口保持、可再点 × / 钮）。
        cx.simulate_prompt_answer("Cancel");
        settle_frames(cx, 8);
        let (guard_off, tabs) = cx.update(|_w, cx| {
            let a = app.read(cx);
            (a.window_close_pending, a.model.borrow().tabs.len())
        });
        assert!(!guard_off, "取消后守卫应复位");
        assert_eq!(tabs, 1, "取消 → tab 应保持打开");
        assert!(!cx.has_pending_prompt(), "确认框已应答");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 双击最大化判定路由（`#title-drag` 双击）：默认测试窗口可缩放 + 平台支持最大化 →
    /// 判定成立（Linux 运行时双击标题栏才最大化）。真实 zoom 被 `cfg!(test)` 编译掉，
    /// 此处只证判定/路由可达（avoid headless 无法造 click_count==2 的实机观感）。
    #[gpui::test]
    async fn titlebar_double_click_should_zoom_gate(cx: &mut TestAppContext) {
        init_test(cx);
        let (_, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(px(980.), px(720.)));
        settle_frames(cx, 3);
        let zoom = cx.update(|window, _cx| EditorApp::titlebar_double_click_should_zoom(window));
        assert!(zoom, "默认测试窗口应判定「可双击最大化」");
    }
