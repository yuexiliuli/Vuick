// 主题切换滚动锚定回归：
// 1) 纯颜色主题切换（不改字体/字号/行高等布局度量）必须保持当前阅读位置，且不推进
//    theme_gen / 基础布局代（不重排、不清 block_layout）；带外/带内真高不丢失。
// 2) 几何度量变化的主题切换（行高/字号/字体变）必须按旧布局锚点 (block, frac) 补偿
//    新布局滚动偏移，保持视口顶块/块内比例/源码行不变。
//
// 测试宿主镜像 `drive_wy_host`：每帧按 `ScrollHandle` 当前偏移推 `set_viewport_top`，
// 并把 WyEditor 放进带 base pad 的 `overflow_y_scroll` 容器（与生产 #live-body 同构）。

struct ThemeAnchorHost {
    ed: Entity<WyEditor>,
    vhand: gpui::ScrollHandle,
    pad: f32,
    renders: std::rc::Rc<std::cell::Cell<usize>>,
}
impl Render for ThemeAnchorHost {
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
            .id("wy-theme-anchor-host")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.vhand)
            .child(
                gpui::div()
                    .id("wy-theme-anchor-body")
                    .debug_selector(|| "wy-theme-anchor-body".into())
                    .w_full()
                    .pt(px(self.pad))
                    .pb(px(self.pad))
                    .child(self.ed.clone()),
            )
    }
}

/// 纯颜色主题切换判别夹具：每段由大量宽字符 `W` 组成——`estimate_height` 用 ASCII
/// 0.5em 近似字符宽（行数偏少），真实整形按实际字形宽折行（行数更多），故带内整形真高
/// 与带外估算高存在显著差。若颜色切换误清 `block_layout`，带内真高丢失回到估算 →
/// 视口顶/偏移明显漂移（撤修复必红）。
fn ta_color_doc(paras: usize) -> String {
    let unit = "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW";
    let mut s = String::new();
    for i in 0..paras {
        s.push_str(&format!("p{i:03} {unit}{unit}\n\n"));
    }
    s
}

fn ta_doc(paras: usize) -> String {
    let unit = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau ";
    let body = format!("{unit}{unit}{unit}{unit}");
    let mut s = String::new();
    for i in 0..paras {
        s.push_str(&format!("par{i:03} {body}\n\n"));
    }
    s
}

fn ta_draw(vcx: &mut VisualTestContext, times: usize) {
    for _ in 0..times {
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            let _ = window.simulate_next_frame(cx);
            let _ = window.refresh();
        });
        vcx.run_until_parked();
    }
}

fn ta_mount<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    pad: f32,
    w: f32,
    h: f32,
) -> (
    Entity<ThemeAnchorHost>,
    Entity<WyEditor>,
    gpui::ScrollHandle,
    &'a mut VisualTestContext,
) {
    let vhand = gpui::ScrollHandle::new();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        ed.update(cx, |e, _| e.set_host_scroll(Some(vhand.clone()), pad));
        ThemeAnchorHost {
            ed,
            vhand: vhand.clone(),
            pad,
            renders: std::rc::Rc::new(std::cell::Cell::new(0)),
        }
    });
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    vcx.simulate_resize(size(px(w), px(h)));
    vcx.run_until_parked();
    ta_draw(vcx, 2);
    (host, ed, vhand, vcx)
}

fn ta_frame(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext) -> std::rc::Rc<super::Frame> {
    ed.read_with(vcx, |e, _| e.rd.borrow().frame.borrow().clone())
        .expect("帧应已建")
}

/// 深滚到指定块附近并等带内整形/锚定收敛，返回 `(锚点(block,frac), 顶层源码行, offset)`。
fn ta_scroll_to(
    ed: &Entity<WyEditor>,
    vhand: &gpui::ScrollHandle,
    vcx: &mut VisualTestContext,
    pad: f32,
    target_line: usize,
    frac: f32,
) -> ((usize, f32), Option<usize>, f32) {
    let approx_top = {
        let f = ta_frame(ed, vcx);
        let blk = f
            .block_index_for_src_line(target_line)
            .expect("目标行应在块内");
        f.block_top(blk) + frac * f.block_height(blk)
    };
    vhand.set_offset(point(px(0.), px(-(approx_top + pad))));
    ta_draw(vcx, 8);
    let top = (-vhand.offset().y).as_f32() - pad;
    let anchor = ed
        .read_with(vcx, |e, _| e.block_of_px(top))
        .expect("块定位");
    let line = ed.read_with(vcx, |e, _| e.top_source_line());
    let off = vhand.offset().y.as_f32();
    (anchor, line, off)
}

fn ta_assert_kept(
    ed: &Entity<WyEditor>,
    vcx: &mut VisualTestContext,
    vhand: &gpui::ScrollHandle,
    pad: f32,
    anchor: (usize, f32),
    line: Option<usize>,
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
    let line_after = ed.read_with(vcx, |e, _| e.top_source_line());
    assert_eq!(
        line_after, line,
        "{label}: 视口顶源码行应保持不变（期望 {line:?}，实际 {line_after:?}）"
    );
}

fn ta_run_color_only(cx: &mut TestAppContext, epub: bool) {
    let text = ta_color_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    if epub {
        ed.update(vcx, |e, _| {
            e.set_editable(false);
            e.set_epub(true);
        });
        ta_draw(vcx, 6);
    }
    let target_line = 2 * 90;
    let (anchor, line_before, off_before) = ta_scroll_to(&ed, &vhand, vcx, pad, target_line, 0.35);
    let top_before = (-off_before) - pad;
    assert!(
        anchor.0 > 40 && top_before > 2000.,
        "夹具前提：应深滚到靠后块（block={} top={top_before:.1}）",
        anchor.0
    );
    let (epoch_before, tgen_before, glyph_before, width_caps_before, theme_caps_before) = ed
        .read_with(vcx, |e, _| {
            let rd = e.rd.borrow();
            (
                e.block_layout_epoch(),
                rd.theme_gen.get(),
                rd.glyph_gen.get(),
                e.width_anchor_capture_count(),
                e.theme_anchor_capture_count(),
            )
        });
    assert!(epoch_before.is_some(), "前置：基础布局应已建立");
    let text_before = ed.read_with(vcx, |e, _| e.test_theme_fg());
    let dark_before = ed.read_with(vcx, |e, _| e.test_theme_is_dark());
    let stores_before = ed.read_with(vcx, |e, _| e.test_frame_store_count());
    let cgen_before = ed.read_with(vcx, |e, _| e.test_color_gen());
    let last_fg_before = ed.read_with(vcx, |e, _| e.test_last_shaped_text_fg());
    assert_eq!(
        last_fg_before,
        Some(text_before),
        "前置：切色前可见行整形实际使用旧主题文字色"
    );
    ed.update(vcx, |e, _| {
        let _ = e.take_reshapes();
    });

    // 纯颜色主题：所有布局度量字段逐字保留，仅改色板与 is_dark。
    let mut th = ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone());
    th.text = gpui::rgb(0x123456).into();
    th.accent = gpui::rgb(0x654321).into();
    th.link = gpui::rgb(0xabcdef).into();
    th.is_dark = !dark_before;
    assert!(
        th.layout_eq(&ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone())),
        "夹具前提：颜色主题不得改动任何布局度量字段"
    );
    ed.update(vcx, |e, _| e.set_theme(th));
    let cgen_after = ed.read_with(vcx, |e, _| e.test_color_gen());
    assert_eq!(
        cgen_after,
        cgen_before + 1,
        "颜色主题切换应推进颜色代（帧匹配键）"
    );
    // 颜色分支：不推进 theme_gen / 布局代，不捕捉宽度/主题锚点。
    {
        let (epoch_after, tgen_after, width_caps_after, theme_caps_after) =
            ed.read_with(vcx, |e, _| {
                let rd = e.rd.borrow();
                (
                    e.block_layout_epoch(),
                    rd.theme_gen.get(),
                    e.width_anchor_capture_count(),
                    e.theme_anchor_capture_count(),
                )
            });
        assert_eq!(
            tgen_after, tgen_before,
            "颜色主题切换不得推进 theme_gen（无重排理由）"
        );
        assert_eq!(
            epoch_after, epoch_before,
            "颜色主题切换不得更换基础布局代（不得清 block_layout）"
        );
        assert_eq!(width_caps_after, width_caps_before, "不得误触发宽度锚点");
        assert_eq!(theme_caps_after, theme_caps_before, "不得误触发主题锚点");
    }
    ta_draw(vcx, 8);
    let off_after = vhand.offset().y.as_f32();
    assert!(
        (off_after - off_before).abs() < 0.5,
        "颜色主题切换不得改动宿主滚动偏移（旧 {off_before:.2} → 新 {off_after:.2}）"
    );
    ta_assert_kept(
        &ed,
        vcx,
        &vhand,
        pad,
        anchor,
        line_before,
        if epub {
            "EPUB 只读颜色切换"
        } else {
            "MD 颜色切换"
        },
    );
    // 画面帧/整形侧真实刷新（不只是主题状态字段变化）：帧重建计数已增、帧带新颜色代、
    // 整形计数 > 0、整形实际用色 == 新主题 text 色。
    let stores_after = ed.read_with(vcx, |e, _| e.test_frame_store_count());
    assert!(
        stores_after > stores_before,
        "颜色主题切换后必须重建画面帧（帧写入计数未增：旧色帧仍被复用/收编）"
    );
    let frame_after = ta_frame(&ed, vcx);
    assert_eq!(
        frame_after.cgen, cgen_after,
        "重建帧应携带新颜色代（frame.cgen == color_gen）"
    );
    let reshapes_after = ed.update(vcx, |e, _| e.take_reshapes());
    assert!(
        reshapes_after > 0,
        "颜色主题切换应清整形缓存并重整形可见行（reshapes={reshapes_after}）"
    );
    let text_after = ed.read_with(vcx, |e, _| e.test_theme_fg());
    let dark_after = ed.read_with(vcx, |e, _| e.test_theme_is_dark());
    assert_ne!(text_after, text_before, "切换后正文颜色应已更新");
    assert_eq!(dark_after, !dark_before, "切换后 is_dark 应已更新");
    let last_fg_after = ed.read_with(vcx, |e, _| e.test_last_shaped_text_fg());
    assert_eq!(
        last_fg_after,
        Some(text_after),
        "整形实际使用的文字色应为新主题 text 色（渲染侧已用新色重建）"
    );
    assert_ne!(
        last_fg_after, last_fg_before,
        "整形实际用色应已从旧主题色切换为新主题色"
    );
    let glyph_after = ed.read_with(vcx, |e, _| e.rd.borrow().glyph_gen.get());
    assert!(
        glyph_after > glyph_before,
        "颜色切换应推进字形代以刷新颜色相关缓存"
    );
}

/// P2 判别：窄宽（< `WY_PROBE_MIN_WIDTH_PX`=100）测量走探测分支时，颜色切换后的旧色
/// 活跃帧不得被 `active_match` 收编——`Frame.cgen` 进 `matches_epoch`/`frame_matches`
/// 使旧色帧失配，必须重建新色帧（帧地址变 + 帧颜色代=新 `color_gen` + 整形实际用新
/// `theme.text`）。撤 `color_gen` 入帧匹配 → 窄宽探测沿用保留的旧色活跃帧 → 本测红。
#[gpui::test]
fn theme_anchor_color_refresh_under_narrow_probe_width(cx: &mut TestAppContext) {
    let text = ta_doc(12);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    vcx.simulate_resize(size(px(80.), px(600.)));
    ta_draw(vcx, 4);
    let frame_before = ta_frame(&ed, vcx);
    assert!(
        f32::from(frame_before.width) < 100.0,
        "夹具前提：帧宽应落入探测档（<100px），实得 {:.1}",
        f32::from(frame_before.width)
    );
    let stores_before = ed.read_with(vcx, |e, _| e.test_frame_store_count());
    let fg_before = ed.read_with(vcx, |e, _| e.test_theme_fg());
    let dark_before = ed.read_with(vcx, |e, _| e.test_theme_is_dark());
    assert_eq!(
        ed.read_with(vcx, |e, _| e.test_last_shaped_text_fg()),
        Some(fg_before),
        "前置：窄宽帧已按旧主题整形"
    );
    let mut th = ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone());
    th.text = gpui::rgb(0x345678).into();
    th.accent = gpui::rgb(0x876543).into();
    th.is_dark = !dark_before;
    assert!(
        th.layout_eq(&ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone())),
        "夹具前提：颜色主题不得改动任何布局度量字段"
    );
    let cgen_before = ed.read_with(vcx, |e, _| e.test_color_gen());
    ed.update(vcx, |e, _| e.set_theme(th));
    assert_eq!(
        ed.read_with(vcx, |e, _| e.test_color_gen()),
        cgen_before + 1,
        "颜色主题切换应推进颜色代"
    );
    ta_draw(vcx, 4);
    let stores_after = ed.read_with(vcx, |e, _| e.test_frame_store_count());
    assert!(
        stores_after > stores_before,
        "窄宽探测路径下颜色切换仍必须重建新色帧（不得收编旧色活跃帧）"
    );
    let new_fg = ed.read_with(vcx, |e, _| e.test_theme_fg());
    assert_eq!(
        ed.read_with(vcx, |e, _| e.test_frame_cgen()),
        Some(cgen_before + 1),
        "重建帧应携带新颜色代"
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.test_last_shaped_text_fg()),
        Some(new_fg),
        "窄宽下整形实际用色应为新主题 text 色"
    );
    assert!(
        vhand.offset().y.as_f32().abs() < 0.5,
        "顶端窄宽颜色切换不应滚动（offset={:.2}）",
        vhand.offset().y.as_f32()
    );
}

#[gpui::test]
fn theme_anchor_color_only_keeps_position_md(cx: &mut TestAppContext) {
    ta_run_color_only(cx, false);
}

#[gpui::test]
fn theme_anchor_color_only_keeps_position_epub(cx: &mut TestAppContext) {
    ta_run_color_only(cx, true);
}

/// 几何度量变化的主题切换（改行高/字号，参照 batch3a）：深滚后按旧布局锚点补偿新布局
/// 偏移，settle 后视口顶 `(block, frac, top_source_line)` 保持不变。
/// 判别式：撤掉主题锚点 → 旧像素偏移在新布局下落到更早块/不同源码行（必红）。
#[gpui::test]
fn theme_anchor_geometry_change_keeps_position(cx: &mut TestAppContext) {
    let text = ta_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    let target_line = 2 * 90;
    let (anchor, line_before, off_before) = ta_scroll_to(&ed, &vhand, vcx, pad, target_line, 0.35);
    let top_before = (-off_before) - pad;
    assert!(
        anchor.0 > 40 && top_before > 2000.,
        "夹具前提：应深滚到靠后块（block={} top={top_before:.1}）",
        anchor.0
    );
    assert_eq!(
        line_before,
        Some(ta_frame(&ed, vcx).base.borrow().src_line(anchor.0) as usize),
        "夹具前提：视口顶源码行应等于锚定块起始行"
    );

    let mut th = ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone());
    th.para_line = px(34.);
    th.code_line = px(30.);
    th.font_size = px(21.);
    ed.update(vcx, |e, _| e.set_theme(th));
    ta_draw(vcx, 16);

    // 判别式：新布局下锚定块顶显著下移（行高变大）→ 若沿用旧像素偏移会落到更早块。
    {
        let f = ta_frame(&ed, vcx);
        let new_top = f.block_top(anchor.0);
        assert!(
            new_top > top_before + 200.0,
            "夹具前提：重排后锚定块顶应显著下移（old_top={top_before:.1}, new_top={new_top:.1}）"
        );
    }
    let off_after = vhand.offset().y.as_f32();
    assert!(
        (off_after - off_before).abs() > 200.0,
        "几何变化后宿主偏移应按新布局补偿（旧 {off_before:.1} → 新 {off_after:.1}）"
    );
    ta_assert_kept(&ed, vcx, &vhand, pad, anchor, line_before, "几何主题切换");
    let theme_caps = ed.read_with(vcx, |e, _| e.theme_anchor_capture_count());
    assert!(
        theme_caps >= 1,
        "几何主题切换应捕捉并收敛主题锚点（captures={theme_caps}）"
    );
}

fn ta_set_geometry_theme(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext, fs: f32, lh: f32) {
    let mut th = ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone());
    th.para_line = px(lh);
    th.code_line = px(lh - 4.);
    th.font_size = px(fs);
    ed.update(vcx, |e, _| e.set_theme(th));
}

/// 验收 3（用户接管）：几何主题重排收敛窗口内用户滚动（宿主偏移偏离我方上次写入
/// > 8px）→ 立即弃锚不拉回；顶部 `top<=0` 不捕捉；显式 `scroll_target` 优先于主题锚。
#[gpui::test]
fn theme_anchor_user_scroll_during_convergence_wins(cx: &mut TestAppContext) {
    let text = ta_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    let target_line = 2 * 90;
    let (anchor, _line, _off) = ta_scroll_to(&ed, &vhand, vcx, pad, target_line, 0.35);
    assert!(anchor.0 > 40, "夹具前提：应深滚");

    ta_set_geometry_theme(&ed, vcx, 21., 34.);
    assert!(
        ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "几何主题切换应捕捉待收敛锚点"
    );
    let captures0 = ed.read_with(vcx, |e, _| e.theme_anchor_capture_count());
    // 单帧 draw：layout 期首写偏移，prepaint 确认待下一帧（锚点仍活跃）。
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(
        ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "首帧写入后应仍保留锚点等待下一帧确认收敛"
    );
    let auto_off = vhand.offset().y.as_f32();
    let user_off = auto_off - 300.0;
    vhand.set_offset(point(px(0.), px(user_off)));
    let still_pending = ed.read_with(vcx, |e, _| e.advance_theme_restore());
    assert!(!still_pending, "用户接管后应停止收敛（advance 返回 false）");
    assert!(
        !ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "用户接管后应立即弃锚"
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.theme_anchor_capture_count()),
        captures0,
        "用户接管后不得计入主题重锚收敛"
    );
    assert!(
        (vhand.offset().y.as_f32() - user_off).abs() < 1.0,
        "用户滚动落点不得被主题锚拉回（期望 {user_off:.1}，实际 {:.1}）",
        vhand.offset().y.as_f32()
    );
    assert!(auto_off.is_finite());
}

#[gpui::test]
fn theme_anchor_skips_at_top_and_respects_explicit_scroll_target(cx: &mut TestAppContext) {
    let text = ta_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    let orig = ed.read_with(vcx, |e, _| e.rd.borrow().theme.clone());

    // (a) 顶部（top <= 0）：不捕捉主题锚，偏移保持在顶部（不把内衬 pad 当滚动位移）。
    assert!(
        (-vhand.offset().y).as_f32() - pad <= 0.5,
        "夹具前提：初始在顶部"
    );
    let top0 = ed.read_with(vcx, |e, _| e.top_source_line());
    ta_set_geometry_theme(&ed, vcx, 21., 34.);
    assert!(
        !ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "顶部 top<=0 不得捕捉主题锚点"
    );
    ta_draw(vcx, 10);
    assert!(
        vhand.offset().y.as_f32().abs() < 0.5,
        "顶部主题切换不得凭空滚动（offset={:.2}）",
        vhand.offset().y.as_f32()
    );
    assert_eq!(ed.read_with(vcx, |e, _| e.top_source_line()), top0);
    assert_eq!(
        ed.read_with(vcx, |e, _| e.theme_anchor_capture_count()),
        0,
        "顶部未捕捉锚点 → 主题重锚收敛计数为 0"
    );

    // (b) 显式 scroll_target 优先：几何主题切换不捕捉主题锚，目标行按新布局落入视口顶。
    ed.update(vcx, |e, _| e.set_theme(orig));
    ta_draw(vcx, 10);
    let (_anchor, _line, _off) = ta_scroll_to(&ed, &vhand, vcx, pad, 2 * 90, 0.35);
    let target_line = 2 * 20;
    let caps_before = ed.read_with(vcx, |e, _| e.theme_anchor_capture_count());
    ed.update(vcx, |e, _| {
        e.set_scroll_target(target_line);
    });
    ta_set_geometry_theme(&ed, vcx, 21., 34.);
    assert!(
        !ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "显式 scroll_target 活跃时不得捕捉主题锚（目标优先）"
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.scroll_target_line()),
        Some(target_line),
        "显式目标应保留"
    );
    ta_draw(vcx, 20);
    let top_line = ed.read_with(vcx, |e, _| e.top_source_line());
    assert_eq!(
        top_line,
        Some(target_line),
        "显式目标应按新布局落到目标块顶（期望 {target_line}，实际 {top_line:?}）"
    );
    assert_eq!(
        ed.read_with(vcx, |e, _| e.theme_anchor_capture_count()),
        caps_before,
        "显式目标优先时不得计入主题重锚收敛"
    );
}

/// 验收 4（首帧）：几何主题切换后**单帧**（不跑多帧 settle）即已按新布局写偏移并同步
/// `viewport_top_px`（render 前置消费方 top_source_line 立即可读新顶），锚点待下帧确认。
/// 撤 layout 期首写/不同步顶 → 本测红。
#[gpui::test]
fn theme_anchor_first_frame_after_geometry_change_is_anchored(cx: &mut TestAppContext) {
    let text = ta_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    let (anchor, line_before, off_before) = ta_scroll_to(&ed, &vhand, vcx, pad, 2 * 90, 0.35);
    assert!(anchor.0 > 40, "夹具前提：应深滚");

    ta_set_geometry_theme(&ed, vcx, 21., 34.);
    // 只触发一次 draw，不跑 settle 循环。
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert!(
        ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "首帧后锚点应仍活跃等待确认"
    );
    let new_off = vhand.offset().y.as_f32();
    assert!(
        (new_off - off_before).abs() > 200.0,
        "首帧宿主偏移应已按新布局锚点调整（旧 {off_before:.1} → 新 {new_off:.1}）"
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
    // 注：首帧 draw 内 prepaint 会按新偏移重建可视带并再次细化锚点目标（带内整形真高
    // 替换带外估算高），宿主滚动容器 bounds 可能仍是一细化之差的中间值；偏移/视口顶/
    // 锚定块已由 layout 期首写 + 同步保证，下帧收敛到精确值。
}

/// 验收 5（连续主题切换）：待收敛锚点期间再次几何切换主题 → 旧锚点保留（不丢），
/// 按最终布局一次收敛到原阅读位置。
#[gpui::test]
fn theme_anchor_consecutive_theme_switches_keep_position(cx: &mut TestAppContext) {
    let text = ta_doc(130);
    let pad = 8.0f32;
    let (_host, ed, vhand, vcx) = ta_mount(cx, &text, pad, 1600., 600.);
    let (anchor, line_before, _off) = ta_scroll_to(&ed, &vhand, vcx, pad, 2 * 90, 0.35);
    assert!(anchor.0 > 40, "夹具前提：应深滚");

    ta_set_geometry_theme(&ed, vcx, 21., 34.);
    assert!(ed.read_with(vcx, |e, _| e.theme_anchor_active()));
    // 第二次几何切换（锚点仍在途）：保留旧锚不丢。
    ta_set_geometry_theme(&ed, vcx, 19., 30.);
    assert!(
        ed.read_with(vcx, |e, _| e.theme_anchor_active()),
        "连续主题切换不得丢弃在途主题锚点"
    );
    ta_draw(vcx, 18);
    ta_assert_kept(&ed, vcx, &vhand, pad, anchor, line_before, "连续主题切换");
}
