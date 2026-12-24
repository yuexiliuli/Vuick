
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

