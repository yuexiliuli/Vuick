// 滚轮遮挡回归（WyEditor 窗口级滚轮监听）：元素 prepaint 插入 Normal hitbox 并
// 以 `should_handle_scroll(window)` 门控后，浮层遮挡期间不触发 on_scroll_wheel
// （mermaid 聚焦缩放/宿主滚动均不穿透）；浮层关闭后恢复正常。

struct WyScrollOcclusionHost {
    ed: Entity<WyEditor>,
    vhand: gpui::ScrollHandle,
    overlay: bool,
}

impl Render for WyScrollOcclusionHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::{
            InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
            Styled as _,
        };
        let mut root = gpui::div().id("wy-occ-root").size_full().relative().child(
            gpui::div()
                .id("wy-occ-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.vhand)
                .child(self.ed.clone()),
        );
        if self.overlay {
            root = root.child(
                gpui::deferred(
                    gpui::div()
                        .id("wy-occ-overlay")
                        .debug_selector(|| "wy-occ-overlay".into())
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .occlude(),
                )
                .with_priority(100),
            );
        }
        root
    }
}

/// 判别式：WyEditor 宿主无遮挡时滚轮正常（宿主滚动）；浮层遮挡后聚焦 mermaid 卡片
/// 上方滚轮不得缩放/消费（不穿透）；宿主文本区滚轮也不得穿透；关闭浮层后恢复。
#[gpui::test]
fn wy_scroll_wheel_respects_overlay_occlusion(cx: &mut TestAppContext) {
    use super::BlockCard;
    cx.update(crate::test_support::bind_local_keymaps);
    let mut text = String::from("```mermaid\ngraph TD\nA-->B\n```\n");
    for i in 0..80 {
        text.push_str(&format!(
            "段落 {i}：用于让 WYSIWYG 宿主内容超过一屏验证滚轮。\n\n"
        ));
    }
    let vhand = gpui::ScrollHandle::new();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(&text));
        ed.update(cx, |e, _| e.set_host_scroll(Some(vhand.clone()), 0.));
        WyScrollOcclusionHost {
            ed,
            vhand: vhand.clone(),
            overlay: false,
        }
    });
    let vcx: &mut VisualTestContext = vcx;
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.simulate_resize(gpui::size(gpui::px(620.), gpui::px(400.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    // 取 mermaid 卡片行（聚焦后滚轮缩放的对象）与文本区滚轮点。
    let (block, card_y) = {
        let f = ed
            .read_with(vcx, |e, _| e.rd.borrow().frame.borrow().clone())
            .expect("首帧应已建帧");
        let row = f
            .rows
            .iter()
            .find(|r| matches!(&r.extra.card, Some(BlockCard::Mermaid)))
            .expect("夹具应含 mermaid 卡片");
        (row.src_line, f32::from(row.top) + 10.0)
    };
    ed.update(vcx, |e, _| e.set_focused_mermaid_for_test(Some(block)));
    let wheel_at = |vcx: &mut VisualTestContext, pos: gpui::Point<gpui::Pixels>| {
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-120.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    };
    let card_pos = gpui::point(gpui::px(300.), gpui::px(card_y));
    // 1) 无遮挡：正常滚轮缩放聚焦的 mermaid 卡片（窗口监听路径）。
    let z0 = ed.read_with(vcx, |e, _| e.mermaid_zoom(block));
    wheel_at(vcx, card_pos);
    let z1 = ed.read_with(vcx, |e, _| e.mermaid_zoom(block));
    assert!(
        z1 < z0,
        "无遮挡时聚焦 mermaid 卡片上滚轮应正常缩放（{z0} → {z1}）"
    );

    // 2) 浮层遮挡：mermaid 区域滚轮不得穿透缩放；宿主文本区滚轮也不得滚宿主。
    host.update(vcx, |h, cx| {
        h.overlay = true;
        cx.notify();
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(
        vcx.debug_bounds("wy-occ-overlay").is_some(),
        "遮挡浮层应渲染"
    );
    wheel_at(vcx, card_pos);
    let z_blocked = ed.read_with(vcx, |e, _| e.mermaid_zoom(block));
    assert_eq!(
        z_blocked, z1,
        "浮层遮挡下 mermaid 卡片滚轮不得穿透缩放（{z1} → {z_blocked}）"
    );
    let host_before = f32::from(vhand.offset().y);
    let text_pos = gpui::point(gpui::px(300.), gpui::px(380.));
    wheel_at(vcx, text_pos);
    assert_eq!(
        f32::from(vhand.offset().y),
        host_before,
        "浮层遮挡下 WyEditor 宿主文本区滚轮不得穿透滚动"
    );

    // 3) 关闭浮层：mermaid 缩放与宿主滚轮均恢复。
    host.update(vcx, |h, cx| {
        h.overlay = false;
        cx.notify();
    });
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    wheel_at(vcx, card_pos);
    let z_after = ed.read_with(vcx, |e, _| e.mermaid_zoom(block));
    assert!(
        z_after < z_blocked,
        "浮层关闭后 mermaid 卡片滚轮应恢复缩放（{z_blocked} → {z_after}）"
    );
    vhand.set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    wheel_at(vcx, text_pos);
    assert!(
        f32::from(vhand.offset().y) < -1.0,
        "浮层关闭后 WyEditor 宿主滚轮应恢复正常"
    );
}
