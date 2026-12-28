
    // 通知生命周期/点击语义回归（方案 A2）：默认/显式 autohide、粘性通知、点击只清自己、
    // 同 key 替换竞态、PDF toast 统一自动消失。
    use ui::notification::Notification;

    struct AutohideDefault;
    struct StickyToast;
    struct ClickToast;
    struct RaceToast;

    fn push_note(app: &Entity<EditorApp>, cx: &mut VisualTestContext, note: Notification) {
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| app.push_notification(note, cx));
        });
    }

    fn messages(app: &Entity<EditorApp>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_window, cx| {
            app.read(cx)
                .notifications
                .iter()
                .map(|n| n.message_str().to_string())
                .collect()
        })
    }

    fn advance(cx: &mut VisualTestContext, secs: u64) {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(secs));
        for _ in 0..10 {
            cx.run_until_parked();
        }
    }

    fn draw_frame(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.run_until_parked();
    }

    /// 第一张卡片（top=68、left=980-320-4=656）中心附近坐标（标题单行卡高 ~36）。
    fn first_card_click_point() -> gpui::Point<gpui::Pixels> {
        gpui::point(gpui::px(816.), gpui::px(85.))
    }

    #[gpui::test]
    async fn notification_default_autohide_removes_after_five_seconds(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        cx.run_until_parked();
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<AutohideDefault>(gpui::ElementId::from("auto-default"))
                .title("自动消失")
                .message("默认自动消失"),
        );
        assert_eq!(messages(&app, cx), vec!["默认自动消失"]);
        assert!(
            cx.update(|_w, cx| app.read(cx).notifications[0].should_autohide()),
            "默认通知应 should_autohide()=true"
        );
        advance(cx, 4);
        assert_eq!(messages(&app, cx), vec!["默认自动消失"], "4s < 5s 应仍在");
        advance(cx, 2);
        assert!(messages(&app, cx).is_empty(), "6s > 5s 应已自动移除");
    }

    #[gpui::test]
    async fn sticky_notification_survives_past_deadline_and_click_dismisses(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        cx.run_until_parked();
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<StickyToast>(gpui::ElementId::from("sticky-1"))
                .title("粘性")
                .message("粘性通知")
                .autohide(false),
        );
        assert!(
            !cx.update(|_w, cx| app.read(cx).notifications[0].should_autohide()),
            ".autohide(false) 应 should_autohide()=false"
        );
        advance(cx, 6);
        assert_eq!(messages(&app, cx), vec!["粘性通知"], "粘性通知 >5s 仍应存在");
        draw_frame(cx);
        cx.simulate_click(first_card_click_point(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(messages(&app, cx).is_empty(), "点击卡片后粘性通知应移除");
    }

    #[gpui::test]
    async fn clicking_one_notification_only_dismisses_itself(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        cx.run_until_parked();
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<ClickToast>(gpui::ElementId::from("click-a"))
                .title("甲")
                .message("通知甲")
                .autohide(false),
        );
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<ClickToast>(gpui::ElementId::from("click-b"))
                .title("乙")
                .message("通知乙")
                .autohide(false),
        );
        assert_eq!(messages(&app, cx), vec!["通知甲", "通知乙"]);
        draw_frame(cx);
        // 真实点第一张卡片：只应移除「通知甲」，「通知乙」保留（旧 retain 谓词方向反会清乙留甲）。
        cx.simulate_click(first_card_click_point(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            messages(&app, cx),
            vec!["通知乙"],
            "点击只应移除被点击项，其余并存通知保留"
        );
    }

    #[gpui::test]
    async fn replacing_same_key_autohide_notification_invalidates_old_timer(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        cx.run_until_parked();
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<RaceToast>(gpui::ElementId::from("race-key"))
                .title("A")
                .message("旧通知 A")
                .autohide(true),
        );
        advance(cx, 2); // t=2，A 到期在 t=5
        assert_eq!(messages(&app, cx), vec!["旧通知 A"]);
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<RaceToast>(gpui::ElementId::from("race-key"))
                .title("B")
                .message("新通知 B")
                .autohide(true),
        );
        assert_eq!(messages(&app, cx), vec!["新通知 B"], "同 key 推入应替换旧通知");
        advance(cx, 4); // t=6：越过 A 的 t=5 deadline，未到 B 的 t=7 deadline
        assert_eq!(
            messages(&app, cx),
            vec!["新通知 B"],
            "旧 timer 到点不得误删同 key 新通知"
        );
        advance(cx, 2); // t=8 > B 的 t=7 deadline
        assert!(messages(&app, cx).is_empty(), "新通知到自身 deadline 后应移除");
    }

    #[gpui::test]
    async fn pdf_toast_autohides_and_replacement_invalidates_old_timer(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        cx.run_until_parked();
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| app.pdf_toast("PDF", "旧 PDF toast".into(), cx));
        });
        let (msg_a, autohide_a) = cx.update(|_w, cx| {
            let n = &app.read(cx).notifications[0];
            (n.message_str().to_string(), n.should_autohide())
        });
        assert_eq!(msg_a, "旧 PDF toast");
        assert!(autohide_a, "pdf_toast 应走 .autohide(true)");
        advance(cx, 4); // t=4，旧 toast 到期在 t=5
        cx.update(|_window, cx| {
            app.update(cx, |app, cx| app.pdf_toast("PDF", "新 PDF toast".into(), cx));
        });
        let msgs = messages(&app, cx);
        assert_eq!(msgs, vec!["新 PDF toast"], "同固定 key 应替换旧 PDF toast");
        advance(cx, 2); // t=6：越过旧 toast t=5，未到新 toast t=9
        assert_eq!(
            messages(&app, cx),
            vec!["新 PDF toast"],
            "旧 PDF timer 不得误删替换后的新 toast"
        );
        advance(cx, 4); // t=10 > 新 toast t=9
        assert!(messages(&app, cx).is_empty(), "新 PDF toast 到点后应自动移除");
    }

    struct WheelToast;

    /// 滚轮不穿透（通知卡片）：卡片自身 occlude → 卡片区域滚轮不得滚背后编辑器；
    /// 通知层（整窗 absolute 无 hitbox/occlude）空白区域不得整体锁死滚轮，编辑区滚轮仍生效。
    #[gpui::test]
    async fn notification_card_wheel_does_not_penetrate_editor(cx: &mut TestAppContext) {
        init_test(cx);
        let (app, cx) = add_app(cx);
        cx.simulate_resize(gpui::size(gpui::px(980.), gpui::px(720.)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
        let f = std::env::temp_dir().join(format!("gpui-note-wheel-{}.rs", std::process::id()));
        let mut text = String::new();
        for i in 0..400 {
            text.push_str(&format!("let l{i} = {i};\n"));
        }
        std::fs::write(&f, &text).unwrap();
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_file(f.to_str().unwrap(), window, cx));
        });
        for _ in 0..8 {
            cx.run_until_parked();
            let _ = cx.cx.refresh();
            cx.run_until_parked();
        }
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
        push_note(
            &app,
            cx,
            Notification::new()
                .id1::<WheelToast>(gpui::ElementId::from("wheel-toast"))
                .title("滚轮")
                .message("通知卡片区域")
                .autohide(false),
        );
        draw_frame(cx);
        draw_frame(cx);
        let ed_before = desired(cx);
        assert_eq!(ed_before, 0.0, "初始编辑器在顶部");
        // 卡片中心（980 宽窗：卡片 x 656..976、top 68）派发滚轮。
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: first_card_click_point(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-120.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        draw_frame(cx);
        assert_eq!(
            desired(cx),
            ed_before,
            "通知卡片区域滚轮不得穿透滚动背后编辑器"
        );
        // 通知层空白区域（编辑区下部，卡片之外）：滚轮应正常滚编辑器。
        let eb = cx.debug_bounds("code-editor").expect("编辑区应渲染");
        let empty_pos = gpui::point(
            gpui::px(eb.origin.x.as_f32() + eb.size.width.as_f32() / 2.),
            gpui::px(eb.origin.y.as_f32() + eb.size.height.as_f32() * 0.75),
        );
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: empty_pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-120.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        draw_frame(cx);
        assert!(
            desired(cx) > ed_before + 1.0,
            "通知层空白区域不得锁死滚轮：编辑区滚轮应生效（{ed_before:.0} → {:.0}）",
            desired(cx)
        );
        let _ = std::fs::remove_file(&f);
    }

