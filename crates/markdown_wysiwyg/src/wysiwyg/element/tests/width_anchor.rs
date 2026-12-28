// 宽度变化滚动锚定回归（侧栏开关 / 面板拖宽 / 窗口改宽导致正文重排）：
// 长折行文档深滚后把可用宽度从 W1 变到 W2（收窄/变宽两向 + 多档连续），
// 视口顶部锚定的块/块内比例/源码行必须保持不变（而不是维持原像素偏移）。
// 若撤掉「宽度重排锚定」，重排后 block_top 抬高、旧像素偏移会落到更早内容（判别式）。
//
// 测试宿主镜像 `drive_wy_host`：每帧按 `ScrollHandle` 当前偏移推 `set_viewport_top`，
// 并把 WyEditor 放进带 base pad 的 `overflow_y_scroll` 容器（与生产 #live-body 同构）。

struct WidthAnchorHost {
    ed: Entity<WyEditor>,
    vhand: gpui::ScrollHandle,
    pad: f32,
    renders: std::rc::Rc<std::cell::Cell<usize>>,
}
impl Render for WidthAnchorHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::{
            InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
            Styled as _,
        };
        self.renders.set(self.renders.get() + 1);
        let local_top = (-self.vhand.offset().y).max(gpui::px(0.)).as_f32() - self.pad;
        self.ed.update(cx, |e, _| {
            e.set_host_scroll(Some(self.vhand.clone()), self.pad);
            e.set_viewport_top(local_top);
        });
        gpui::div()
            .id("wy-width-anchor-host")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.vhand)
            .child(
                gpui::div()
                    .id("wy-width-anchor-body")
                    .debug_selector(|| "wy-width-anchor-body".into())
                    .w_full()
                    .pt(px(self.pad))
                    .pb(px(self.pad))
                    .child(self.ed.clone()),
            )
    }
}

/// 长折行文档：每段一块（`\n\n` 分隔），每段约 400 字符 ASCII → 窄宽折行数明显多于宽宽；
/// 越靠后的块累计折行差越大（复现用户「越接近文档结尾偏移越大」）。
fn wa_doc(paras: usize) -> String {
    let unit = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau ";
    let body = format!("{unit}{unit}{unit}{unit}");
    let mut s = String::new();
    for i in 0..paras {
        s.push_str(&format!("par{i:03} {body}\n\n"));
    }
    s
}

fn wa_draw(vcx: &mut VisualTestContext, times: usize) {
    for _ in 0..times {
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            // 测试平台无平台帧循环：手动投递 `request_animation_frame`（on_next_frame）
            // 登记的回调，模拟生产窗口下一帧调度；再标记脏窗口让下轮 draw 继续收敛。
            let _ = window.simulate_next_frame(cx);
            let _ = window.refresh();
        });
        vcx.run_until_parked();
    }
}

fn wa_mount<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    pad: f32,
    w: f32,
    h: f32,
) -> (
    Entity<WidthAnchorHost>,
    Entity<WyEditor>,
    gpui::ScrollHandle,
    &'a mut VisualTestContext,
) {
    let vhand = gpui::ScrollHandle::new();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        ed.update(cx, |e, _| e.set_host_scroll(Some(vhand.clone()), pad));
        WidthAnchorHost {
            ed,
            vhand: vhand.clone(),
            pad,
            renders: std::rc::Rc::new(std::cell::Cell::new(0)),
        }
    });
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.simulate_resize(size(px(w), px(h)));
    vcx.run_until_parked();
    wa_draw(vcx, 2);
    (host, ed, vhand, vcx)
}

fn wa_frame(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext) -> std::rc::Rc<super::Frame> {
    ed.read_with(vcx, |e, _| e.rd.borrow().frame.borrow().clone())
        .expect("帧应已建")
}

/// 与 `WyEditor::block_of_px` 同式（供断言「旧像素偏移在新宽布局下指向更早块」）。
fn wa_block_of_px(f: &super::Frame, top_px: f32) -> (usize, f32) {
    let n = f.block_count();
    let mut lo = 0usize;
    let mut hi = n;
    while lo < hi {
        let mid = (lo + hi) / 2;
        if f.block_top(mid) <= top_px {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let block = lo.saturating_sub(1).min(n - 1);
    let h = f.block_height(block).max(1.);
    (block, ((top_px - f.block_top(block)) / h).clamp(0.0, 1.0))
}

/// 改窗宽并等锚定收敛（多帧：prepaint 写偏移 → 下帧 host 推新视口顶 → 带重建细化）。
fn wa_resize(vcx: &mut VisualTestContext, w: f32, h: f32) {
    vcx.simulate_resize(size(px(w), px(h)));
    vcx.run_until_parked();
    wa_draw(vcx, 8);
}

fn wa_assert_anchor(
    ed: &Entity<WyEditor>,
    vcx: &mut VisualTestContext,
    vhand: &gpui::ScrollHandle,
    pad: f32,
    anchor: (usize, f32),
    expect_line: usize,
    label: &str,
) {
    let top = (-vhand.offset().y).as_f32() - pad;
    let got = ed
        .read_with(vcx, |e, _| e.block_of_px(top))
        .expect("帧应可定位块");
    assert_eq!(
        got.0, anchor.0,
        "{label}: 视口顶锚定块应保持不变（期望块 {}，实际块 {}，top={top:.1}）",
        anchor.0, got.0
    );
    assert!(
        (got.1 - anchor.1).abs() < 0.03,
        "{label}: 块内比例应保持不变（期望 {:.3}，实际 {:.3}）",
        anchor.1,
        got.1
    );
    let line = ed.read_with(vcx, |e, _| e.top_source_line());
    assert_eq!(
        line,
        Some(expect_line),
        "{label}: 视口顶源码行应保持不变（期望 {expect_line}，实际 {line:?}）"
    );
}

/// 验收 1：长文档深滚后改宽（窄→宽、宽→窄）视口顶锚定块/比例/源码行保持不变；
/// 判别式：重排后旧像素偏移在新宽布局下落点块严格早于锚定块（撤修复必红）。
#[gpui::test]
fn width_anchor_keeps_top_block_when_narrowing_and_widening(cx: &mut TestAppContext) {
    let text = wa_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let width_wide = f32::from(wa_frame(&ed, vcx).width);
    assert!(
        width_wide < 1600.,
        "夹具前提：宽窗应触发居中阅读栏钳制（build_w={width_wide} < 1600）"
    );
    // 深滚到第 90 段块附近（先按当前帧估块顶落偏移，再等带内整形细化落定）。
    let target_line = 2 * 90;
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f
            .block_index_for_src_line(target_line)
            .expect("目标行应在块内");
        f.block_top(blk) + 0.35 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let old_top = (-vhand.offset().y).as_f32() - pad;
    let anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(old_top))
        .expect("块定位");
    assert!(
        anchor.0 > 40 && old_top > 2000.,
        "夹具前提：应深滚到文档靠后块（block={} top={old_top:.1}）",
        anchor.0
    );
    let line_before = ed.read_with(vcx, |e, _| e.top_source_line());
    assert_eq!(
        line_before,
        Some(wa_frame(&ed, vcx).base.borrow().src_line(anchor.0) as usize),
        "夹具前提：视口顶源码行应等于锚定块起始行"
    );
    let target_line = line_before.unwrap();

    // 收窄（模拟打开侧栏挤占宽度）。
    wa_resize(vcx, 560., 600.);
    let narrow_w = f32::from(wa_frame(&ed, vcx).width);
    assert!(
        narrow_w < width_wide,
        "收窄应改变布局宽（{width_wide} → {narrow_w}）"
    );
    // 判别式：若没有锚定修复，旧像素偏移 old_top 在新宽布局下落到更早的块。
    {
        let f = wa_frame(&ed, vcx);
        let new_anchor_top = f.block_top(anchor.0);
        assert!(
            new_anchor_top > old_top + 1.0,
            "夹具前提：重排后锚定块顶应显著下移（old_top={old_top:.1}, new_top={new_anchor_top:.1}）"
        );
        let stale = wa_block_of_px(&f, old_top);
        assert!(
            stale.0 < anchor.0,
            "判别式：旧像素偏移在新宽布局下会落到更早块（stale={} < anchor={}）",
            stale.0,
            anchor.0
        );
    }
    wa_assert_anchor(&ed, vcx, &vhand, pad, anchor, target_line, "收窄");

    // 再放宽（模拟关闭侧栏恢复宽度）。
    wa_resize(vcx, 1600., 600.);
    let wide_again = f32::from(wa_frame(&ed, vcx).width);
    assert!(
        (wide_again - width_wide).abs() < 0.01,
        "放宽应恢复原布局宽（{wide_again} vs {width_wide}）"
    );
    wa_assert_anchor(&ed, vcx, &vhand, pad, anchor, target_line, "放宽");
}

/// 验收 3：宽度未变时不得触发任何宽度锚点捕捉/重钉（不干扰用户正常滚动）；
/// 真实改宽才捕捉一次（对照证明探针有效）。
#[gpui::test]
fn width_anchor_unchanged_width_does_not_reanchor_or_override_user_scroll(cx: &mut TestAppContext) {
    let text = wa_doc(120);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f.block_index_for_src_line(2 * 70).expect("目标行应在块内");
        f.block_top(blk) + 0.25 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let top = (-vhand.offset().y).as_f32() - pad;
    assert!(top > 2000., "夹具前提：应深滚（top={top:.1}）");
    let captures0 = ed.read_with(vcx, |e, _| e.width_anchor_capture_count());

    // 同宽连续重绘：不得捕捉/重钉，偏移保持不变。
    wa_draw(vcx, 4);
    assert_eq!(
        ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
        captures0,
        "宽度未变时不得触发宽度锚点捕捉"
    );
    assert!(
        ((-vhand.offset().y).as_f32() - pad - top).abs() < 0.01,
        "宽度未变时不得改写宿主滚动偏移"
    );

    // 同宽下用户继续滚动：偏移必须停在用户落点，不得被锚点重钉拉回。
    let user_top = top + 260.0;
    vhand.set_offset(point(px(0.), px(-(user_top + pad))));
    wa_draw(vcx, 6);
    assert_eq!(
        ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
        captures0,
        "同宽用户滚动不得触发宽度锚点"
    );
    let after_user = (-vhand.offset().y).as_f32() - pad;
    assert!(
        (after_user - user_top).abs() < 1.0,
        "同宽用户滚动偏移不得被覆盖（期望 {user_top:.1}，实际 {after_user:.1}）"
    );

    // 对照：真实改宽 → 恰好捕捉一次锚点，并保持锚定块不跳。
    let anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(user_top))
        .expect("块定位");
    wa_resize(vcx, 560., 600.);
    assert_eq!(
        ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
        captures0 + 1,
        "真实改宽应恰好捕捉一次宽度锚点"
    );
    let line = wa_frame(&ed, vcx).base.borrow().src_line(anchor.0) as usize;
    wa_assert_anchor(&ed, vcx, &vhand, pad, anchor, line, "改宽对照");
}

/// 验收 2：连续多档拖拽改宽（收窄与变宽交替）不漂移。
#[gpui::test]
fn width_anchor_survives_multi_step_drag_widths(cx: &mut TestAppContext) {
    let text = wa_doc(120);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    // EPUB 只读宿主共用同一 WyEditor：切只读 + EPUB 模式后同一套宽度锚定必须成立。
    ed.update(vcx, |e, _| {
        e.set_editable(false);
        e.set_epub(true);
    });
    wa_draw(vcx, 6);
    let target_line = 2 * 80;
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f
            .block_index_for_src_line(target_line)
            .expect("目标行应在块内");
        f.block_top(blk) + 0.2 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let old_top = (-vhand.offset().y).as_f32() - pad;
    let anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(old_top))
        .expect("块定位");
    assert!(
        anchor.0 > 40 && old_top > 2000.,
        "夹具前提：应深滚到文档靠后块（block={} top={old_top:.1}）",
        anchor.0
    );
    let target_line = wa_frame(&ed, vcx).base.borrow().src_line(anchor.0) as usize;

    for (i, w) in [
        760.0f32, 700., 640., 580., 520., 580., 700., 760., 1000., 1600.,
    ]
    .into_iter()
    .enumerate()
    {
        wa_resize(vcx, w, 600.);
        wa_assert_anchor(
            &ed,
            vcx,
            &vhand,
            pad,
            anchor,
            target_line,
            &format!("多档拖拽 {i} w={w}"),
        );
    }
}

/// 验收 4（P1-2 / P1-1 首帧）：改宽后**单帧**（不跑多帧 settle）即已锚定：
/// layout 期首写赶在父滚动容器 prepaint 偏移快照之前，故首帧宿主偏移与元素
/// prepaint bounds 都已是新偏移；写回同时同步 `viewport_top_px`，render 前置消费方
/// （top_source_line）立即可读新顶。撤掉 layout 期首写 / 不同步 top → 本测红。
#[gpui::test]
fn width_anchor_first_frame_after_resize_is_anchored(cx: &mut TestAppContext) {
    let text = wa_doc(130);
    let pad = 8.0f32;
    let (host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let old_w = f32::from(wa_frame(&ed, vcx).width);
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f.block_index_for_src_line(2 * 90).expect("目标行应在块内");
        f.block_top(blk) + 0.35 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let old_off = vhand.offset().y.as_f32();
    let old_top = -old_off - pad;
    let anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(old_top))
        .expect("块定位");
    let line_before = ed.read_with(vcx, |e, _| e.top_source_line());
    assert!(old_top > 2000., "夹具前提：应深滚（top={old_top:.1}）");
    assert_eq!(
        line_before,
        Some(wa_frame(&ed, vcx).base.borrow().src_line(anchor.0) as usize),
        "夹具前提：视口顶源码行应等于锚定块起始行"
    );
    let renders_before = host.read_with(vcx, |h, _| h.renders.get());

    // 只触发一次 resize 的自动重绘，不跑 wa_draw settle 循环。
    vcx.simulate_resize(size(px(560.), px(600.)));
    vcx.run_until_parked();
    let renders_delta = host.read_with(vcx, |h, _| h.renders.get()) - renders_before;
    assert_eq!(
        renders_delta, 1,
        "首帧判别：resize 后应恰有 1 次重绘（实际 {renders_delta}）"
    );
    let new_w = f32::from(wa_frame(&ed, vcx).width);
    assert!(
        new_w < old_w - 50.,
        "首帧应已用新宽布局（{old_w:.1} → {new_w:.1}）"
    );
    let new_off = vhand.offset().y.as_f32();
    assert!(
        (new_off - old_off).abs() > 200.,
        "首帧宿主偏移应已按锚点大幅调整（旧 {old_off:.1} → 新 {new_off:.1}），而非停留旧偏移"
    );
    let new_top = -new_off - pad;
    let got = ed
        .read_with(vcx, |e, _| e.block_of_px(new_top))
        .expect("帧应可定位块");
    assert_eq!(
        got.0, anchor.0,
        "首帧视口顶锚定块应保持（top={new_top:.1}）"
    );
    assert!(
        (got.1 - anchor.1).abs() < 0.05,
        "首帧块内比例应保持（期望 {:.3}，实际 {:.3}）",
        anchor.1,
        got.1
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.top_source_line()),
        line_before,
        "首帧视口顶源码行应保持（viewport_top_px 需随偏移同步）"
    );
    // 元素 prepaint bounds 的滚动偏移快照也已是新偏移（无首帧旧偏移跳闪）。
    let body = vcx
        .debug_bounds("wy-width-anchor-body")
        .expect("body 应有调试 bounds");
    let body_top = body.origin.y.as_f32();
    assert!(
        (body_top - new_off).abs() < 2.0,
        "首帧 prepaint bounds 应用新偏移：body_top={body_top:.1} vs offset={new_off:.1}"
    );
}

/// 验收 5（P2-2）：同趟多宽探测往返回到基准宽（无净重排）→ 即时还原宿主偏移并清锚，
/// 不误钉、不污染重锚收敛计数；撤掉「回基准宽还原+清锚」→ 偏移/计数断言红。
#[gpui::test]
fn width_anchor_probe_roundtrip_to_base_width_does_not_reanchor(cx: &mut TestAppContext) {
    let text = wa_doc(120);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f.block_index_for_src_line(2 * 70).expect("目标行应在块内");
        f.block_top(blk) + 0.25 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let base_off = vhand.offset().y.as_f32();
    let base_top = -base_off - pad;
    assert!(base_top > 2000., "夹具前提：应深滚（top={base_top:.1}）");
    let base_anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(base_top))
        .expect("块定位");
    let line_before = ed.read_with(vcx, |e, _| e.top_source_line());
    let captures0 = ed.read_with(vcx, |e, _| e.width_anchor_capture_count());
    let f0 = wa_frame(&ed, vcx);
    let base_w = f0.width;
    let band = f0.band;
    let (f_probe, f_base) = vcx.update(|window, cx| {
        let e = ed.read(cx);
        (
            build_frame(e, window, px(700.), band),
            build_frame(e, window, base_w, band),
        )
    });
    assert!(
        f32::from(f_probe.width) < f32::from(base_w),
        "夹具前提：探测宽应窄于基准宽（{:.1} vs {:.1}）",
        f32::from(f_probe.width),
        f32::from(base_w)
    );
    // 基准宽 → 中间探测宽（捕捉锚点并首写偏移）→ 回基准宽。
    ed.update(vcx, |e, _| {
        super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_probe));
    });
    assert!(
        ed.read_with(vcx, |e, _| e.width_anchor_active()),
        "中间宽帧应捕捉待收敛锚点"
    );
    ed.update(vcx, |e, _| {
        super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_base));
    });
    assert!(
        !ed.read_with(vcx, |e, _| e.width_anchor_active()),
        "回到基准宽应清锚（无净重排）"
    );
    assert!(
        (vhand.offset().y.as_f32() - base_off).abs() < 0.01,
        "回到基准宽后宿主偏移应即时还原（基准 {base_off:.2}，实际 {:.2}）",
        vhand.offset().y.as_f32()
    );
    // 再跑几帧：不误钉、收敛计数不增、视口顶块/行不变。
    wa_draw(vcx, 4);
    assert_eq!(
        ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
        captures0,
        "多宽探测往返不得计入重锚收敛"
    );
    assert!(
        (vhand.offset().y.as_f32() - base_off).abs() < 1.0,
        "多宽往返后宿主偏移不得漂移（基准 {base_off:.2}，实际 {:.2}）",
        vhand.offset().y.as_f32()
    );
    let got = ed
        .read_with(vcx, |e, _| e.block_of_px(-vhand.offset().y.as_f32() - pad))
        .expect("块定位");
    assert_eq!(got.0, base_anchor.0, "多宽往返后视口顶块应保持");
    assert_eq!(
        ed.read_with(vcx, |e, _| e.top_source_line()),
        line_before,
        "多宽往返后视口顶源码行应保持"
    );
}

/// 验收 6（P2-1）：锚点收敛窗口内用户主动滚动（宿主偏移偏离我方上次写入 > 阈值）→
/// 立即弃锚，不得把用户拉回锚点目标；撤掉接管判定 → 后续帧被拉回 → 断言红。
#[gpui::test]
fn width_anchor_user_scroll_during_convergence_wins(cx: &mut TestAppContext) {
    let text = wa_doc(120);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f.block_index_for_src_line(2 * 70).expect("目标行应在块内");
        f.block_top(blk) + 0.25 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let base_top = -vhand.offset().y.as_f32() - pad;
    assert!(base_top > 2000., "夹具前提：应深滚（top={base_top:.1}）");
    let captures0 = ed.read_with(vcx, |e, _| e.width_anchor_capture_count());
    let f0 = wa_frame(&ed, vcx);
    let band = f0.band;
    let f_probe = vcx.update(|window, cx| {
        let e = ed.read(cx);
        build_frame(e, window, px(700.), band)
    });
    // 中间宽帧：layout 期已首写偏移并留锚点待 prepaint 收敛。
    ed.update(vcx, |e, _| {
        super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_probe));
    });
    assert!(ed.read_with(vcx, |e, _| e.width_anchor_active()));
    let auto_off = vhand.offset().y.as_f32();
    // 模拟收敛窗口内用户滚轮：在自动落点基础上再下滚 300px。
    let user_off = auto_off - 300.0;
    vhand.set_offset(point(px(0.), px(user_off)));
    // 直接驱动一次 prepaint 收敛步（advance_width_restore）——用户接管应立即弃锚。
    let still_pending = ed.read_with(vcx, |e, _| e.advance_width_restore());
    assert!(!still_pending, "用户接管后应停止收敛（advance 返回 false）");
    assert!(
        !ed.read_with(vcx, |e, _| e.width_anchor_active()),
        "用户接管后应立即弃锚（不再收敛）"
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
        captures0,
        "用户接管后不得计入重锚收敛"
    );
    assert!(
        (vhand.offset().y.as_f32() - user_off).abs() < 1.0,
        "用户滚动落点不得被锚点拉回（期望 {user_off:.1}，实际 {:.1}）",
        vhand.offset().y.as_f32()
    );
    assert!(auto_off.is_finite());
}

/// 准备「待收敛锚点 + 用户滚动」现场：深滚后基准宽 → 700 探测宽 layout 首写（锚点待收敛），
/// 再模拟用户下滚 300px；返回可继续投递的下一档宽帧与基准宽帧。
#[allow(clippy::type_complexity)]
fn wa_pending_probe_with_user_scroll<'a>(
    cx: &'a mut TestAppContext,
    pad: f32,
) -> (
    Entity<WyEditor>,
    gpui::ScrollHandle,
    u64,
    super::Frame,
    super::Frame,
    f32,
    &'a mut VisualTestContext,
) {
    let text = wa_doc(120);
    let (_host, ed, vhand, vcx) = wa_mount(cx, &text, pad, 1600., 600.);
    let approx_top = {
        let f = wa_frame(&ed, vcx);
        let blk = f.block_index_for_src_line(2 * 70).expect("目标行应在块内");
        f.block_top(blk) + 0.25 * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    wa_draw(vcx, 8);
    let base_top = -vhand.offset().y.as_f32() - pad;
    assert!(base_top > 2000., "夹具前提：应深滚（top={base_top:.1}）");
    let captures0 = ed.read_with(vcx, |e, _| e.width_anchor_capture_count());
    let f0 = wa_frame(&ed, vcx);
    let band = f0.band;
    let base_w = f0.width;
    let (f_probe, f_other, f_base) = vcx.update(|window, cx| {
        let e = ed.read(cx);
        (
            build_frame(e, window, px(700.), band),
            build_frame(e, window, px(640.), band),
            build_frame(e, window, base_w, band),
        )
    });
    ed.update(vcx, |e, _| {
        super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_probe));
    });
    assert!(
        ed.read_with(vcx, |e, _| e.width_anchor_active()),
        "中间宽帧应捕捉待收敛锚点"
    );
    let auto_off = vhand.offset().y.as_f32();
    let user_off = auto_off - 300.0;
    vhand.set_offset(point(px(0.), px(user_off)));
    (ed, vhand, captures0, f_other, f_base, user_off, vcx)
}

/// 验收 7（P2-1 续）：待收敛锚点期间用户滚动后，下一帧再改宽（apply 路径）或回基准宽
/// （base 还原路径）都不得把用户偏移覆盖回旧锚点/旧 base；锚点应被清、不计数。撤掉
/// 写回前的统一用户接管判定 → 两分支均写回旧偏移 → 本测红。
#[gpui::test]
fn width_anchor_user_scroll_during_convergence_survives_next_width_and_base_restore(
    cx: &mut TestAppContext,
) {
    let pad = 8.0f32;
    // (a) apply 路径：用户滚动后改到另一档宽（700 → 640）。
    {
        let (ed, vhand, captures0, f_other, _f_base, user_off, vcx) =
            wa_pending_probe_with_user_scroll(cx, pad);
        ed.update(vcx, |e, _| {
            super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_other));
        });
        assert!(
            !ed.read_with(vcx, |e, _| e.width_anchor_active()),
            "再改宽后锚点应被清（不得继续覆盖用户滚动）"
        );
        assert_eq!(
            ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
            captures0,
            "用户接管后不得计入重锚收敛"
        );
        assert!(
            (vhand.offset().y.as_f32() - user_off).abs() < 0.01,
            "apply 路径不得覆盖用户偏移（期望 {user_off:.2}，实际 {:.2}）",
            vhand.offset().y.as_f32()
        );
    }
    // (b) base 还原路径：用户滚动后回到基准宽（700 → base）。
    {
        let (ed, vhand, captures0, _f_other, f_base, user_off, vcx) =
            wa_pending_probe_with_user_scroll(cx, pad);
        ed.update(vcx, |e, _| {
            super::WyEditorElement::store_frame(e, std::rc::Rc::new(f_base));
        });
        assert!(
            !ed.read_with(vcx, |e, _| e.width_anchor_active()),
            "回基准宽后锚点应被清（不得还原到旧 base 偏移）"
        );
        assert_eq!(
            ed.read_with(vcx, |e, _| e.width_anchor_capture_count()),
            captures0,
            "用户接管后不得计入重锚收敛"
        );
        assert!(
            (vhand.offset().y.as_f32() - user_off).abs() < 0.01,
            "base 还原路径不得覆盖用户偏移（期望 {user_off:.2}，实际 {:.2}）",
            vhand.offset().y.as_f32()
        );
    }
}
