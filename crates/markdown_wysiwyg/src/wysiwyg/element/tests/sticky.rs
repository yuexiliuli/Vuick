// 阅读面 Sticky Scroll（设计 A2）：`sync_sticky` 链判定（进入下级标题替换）、px 精确
// （块域无行粒度滞后）、量程（底部最大滚动 offset = 无 sticky 基线 + sticky_px）、
// editor⇄preview 同步不漂移（pad 链主回归，C1#7）、空文档无钉。对齐既有 live 挂载
// 姿势（epub.rs / image.rs：真实 ScrollHandle + overflow_y_scroll 容器 + draw 建帧）。
//
// 测试宿主 render 每次镜像 drive_wy_host 的「先 sync_sticky(local_top, view_h) → 读
// sticky_px() → #*-body py(base + sticky_px)」——内容下移由 body py 承载、偏移写入
// pad 恒为 base（设计 E2 / A2 pad 链审计，禁用含 sticky pad 写 offset）。
//
// 注意：本文件经 include! 并入 `mod tests`（element/tests.rs），与其它测试文件共享
// 同一模块命名空间——不重复声明 `use`（既有 `super::`/gpui 名已由首 include 提供），
// 需要但未在作用域的名用 `super::` / 全限定路径引用。

/// Sticky 测试宿主：真实可滚动容器 + `track_scroll` 句柄 + body py(base+sticky_px)。
/// render 镜像 `drive_wy_host` 的 sync_sticky 时序。
struct StickyWyHost {
    ed: Entity<WyEditor>,
    vhand: gpui::ScrollHandle,
    pad: f32,
}
impl Render for StickyWyHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::{
            InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _,
            Styled as _,
        };
        let local_top = (-self.vhand.offset().y).max(gpui::px(0.)).as_f32() - self.pad;
        self.ed.update(cx, |e, _| {
            e.sync_sticky(local_top, window.viewport_size().height.as_f32());
        });
        let sticky_px = self.ed.read(cx).sticky_px();
        gpui::div()
            .id("wy-sticky-scroll-host")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.vhand)
            .child(
                gpui::div()
                    .id("wy-sticky-body")
                    .w_full()
                    // 内容下移只加顶部内衬（底部钉底不变）——对齐生产 `/E2` 的
                    // `.pt(P+S).pb(P)`（底部最大滚动 offset 只多 sticky_px，C1#5）。
                    .pt(px(self.pad + sticky_px))
                    .pb(px(self.pad))
                    .child(self.ed.clone()),
            )
    }
}

/// 建一个 Sticky 挂载：doc + 注入 host_scroll（pad）+ 真实滚动容器。
fn mount<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    pad: f32,
) -> (
    gpui::Entity<StickyWyHost>,
    Entity<WyEditor>,
    gpui::ScrollHandle,
    &'a mut VisualTestContext,
) {
    let vhand = gpui::ScrollHandle::new();
    let (host, vcx) = cx.add_window_view(|window, cx| {
        let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
        ed.update(cx, |e, _| e.set_host_scroll(Some(vhand.clone()), pad));
        StickyWyHost { ed, vhand: vhand.clone(), pad }
    });
    let ed = host.read_with(vcx, |h, _| h.ed.clone());
    (host, ed, vhand, vcx)
}

/// 挂载 + 定尺寸 + 首帧 draw（建帧）：视口 620×400 窄于 72ch 阅读列 → 无水平移位。
fn mount_and_draw<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
    pad: f32,
) -> (
    gpui::Entity<StickyWyHost>,
    Entity<WyEditor>,
    gpui::ScrollHandle,
    &'a mut VisualTestContext,
) {
    let (host, ed, vhand, vcx) = mount(cx, text, pad);
    vcx.simulate_resize(size(px(620.), px(400.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    (host, ed, vhand, vcx)
}

fn frame(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext) -> Option<std::rc::Rc<super::Frame>> {
    ed.read_with(vcx, |e, _| e.rd.borrow().frame.borrow().clone())
}

/// 源码行所在块的顶 px（元素局部 y）。
fn block_top_of_line(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext, line: usize) -> f32 {
    let f = frame(ed, vcx).expect("帧应已建");
    let b = f.block_index_for_src_line(line).expect("行应在块内");
    f.block_top(b)
}

/// 长正文：`n` 段（每段一块），让章节有足够的块深度。
fn long_body(n: usize, tag: &str) -> String {
    (0..n)
        .map(|i| format!("段落 {tag}-{i}：这是第 {i} 段的正文内容，用于让章节有足够的块深度。\n"))
        .collect()
}

fn chain_lines(ed: &Entity<WyEditor>, vcx: &mut VisualTestContext) -> Vec<usize> {
    ed.read_with(vcx, |e, _| e.sticky_chain().iter().map(|r| r.src_line).collect())
}

/// C1#1/C1#2：链随进入下级标题替换——h1→h2→h3 body 长文 → [h1,h2,h3]；
/// 滚进下一个 h2 的 h3 body → [h1,h2',h3']（证明「进入下级替换」）。
#[gpui::test]
fn sticky_chain_replaces_on_entering_subsection(cx: &mut TestAppContext) {
    let mut text = String::from("# 甲 顶层\n");
    text.push_str(&long_body(2, "甲"));
    text.push_str("## 乙 中层\n");
    text.push_str(&long_body(2, "乙"));
    text.push_str("### 丙 底层\n");
    text.push_str(&long_body(6, "丙"));
    text.push_str("## 乙2 第二中层\n");
    text.push_str(&long_body(2, "乙2"));
    text.push_str("### 丙2 第二底层\n");
    text.push_str(&long_body(6, "丙2"));
    let (_host, ed, _vhand, vcx) = mount_and_draw(cx, &text, 0.);
    // 行号：`# 甲`=0；`## 乙`=0+1(标题)+2(甲体)=3；`### 丙`=3+1+2=6；`## 乙2`=6+1+6=13；
    // `### 丙2`=13+1+2=16。
    let h1 = 0usize;
    let h2 = 3usize;
    let h3 = 6usize;
    let h2b = 13usize;
    let h3b = 16usize;
    // 滚到「丙」body 中段 → 全链 [h1,h2,h3]。
    let top_in_h3 = block_top_of_line(&ed, vcx, h3 + 1) + 20.0;
    ed.update(vcx, |e, _| {
        let _ = e.sync_sticky(top_in_h3, 400.0);
    });
    assert_eq!(chain_lines(&ed, vcx), vec![h1, h2, h3], "滚进 h3 body → 全链 [h1,h2,h3]");
    let chain = ed.read_with(vcx, |e, _| e.sticky_chain());
    assert!(
        chain.iter().any(|r| r.level == 1 && r.text == "甲 顶层")
            && chain.iter().any(|r| r.level == 2 && r.text == "乙 中层")
            && chain.iter().any(|r| r.level == 3 && r.text == "丙 底层"),
        "标题文本 = toc 同款 cleaned 取字"
    );
    // 证明「进入下级替换」：滚进第二个 h2（乙2）下的 h3（丙2）body → 链换为 [h1,h2',h3']。
    let top_in_h3b = block_top_of_line(&ed, vcx, h3b + 1) + 20.0;
    ed.update(vcx, |e, _| {
        let _ = e.sync_sticky(top_in_h3b, 400.0);
    });
    assert_eq!(chain_lines(&ed, vcx), vec![h1, h2b, h3b], "滚进 h2' 的 h3' → 链替换为 [h1,h2',h3']");
    // 链长 × 行高 = sticky_px（C1#4 前半）。
    let sticky_px = ed.read_with(vcx, |e, _| e.sticky_px());
    let row_h = ed.read_with(vcx, |e, _| e.sticky_row_h());
    assert!(
        (sticky_px - 3.0 * row_h).abs() < 0.5,
        "sticky_px == 链长×行高（{sticky_px} vs {})",
        3.0 * row_h
    );
}

/// C1#3：px 精确（块域无行粒度滞后）——滚到标题块 block_top 恰过视口才入链；
/// 未过（含恰在标题块顶 / 块内）不钉。
#[gpui::test]
fn sticky_chain_blocks_px_precise(cx: &mut TestAppContext) {
    let mut text = String::from("# 甲\n");
    text.push_str(&long_body(4, "甲"));
    text.push_str("## 乙\n");
    text.push_str(&long_body(4, "乙"));
    let (_host, ed, _vhand, vcx) = mount_and_draw(cx, &text, 0.);
    let h2 = 5usize; // `## 乙` = 1(甲标题)+4(甲体)=5
    let h2_top = block_top_of_line(&ed, vcx, h2);
    let h2_next = block_top_of_line(&ed, vcx, h2 + 1);
    let row_h = ed.read_with(vcx, |e, _| e.sticky_row_h());
    // 恰在标题块顶 → h2 不钉（start==top），外层 h1 仍钉。
    ed.update(vcx, |e, _| {
        let _ = e.sync_sticky(h2_top, 400.0);
    });
    assert_eq!(chain_lines(&ed, vcx), vec![0], "top 恰=标题块顶 → 该标题不钉、外层仍钉");
    // 标题块内（块域未越过）→ 仍不钉（无行粒度滞后）。
    ed.update(vcx, |e, _| {
        let _ = e.sync_sticky(h2_top + 0.5, 400.0);
    });
    assert_eq!(chain_lines(&ed, vcx), vec![0], "top 在标题块内 → 不钉（块域精确）");
    // 恰过标题块底（下一个块顶）→ 入链 [h1,h2]。
    let gap = h2_next - h2_top;
    assert!(
        gap > row_h * 0.5,
        "夹具前提：h2 块高足够（{gap:.1} vs 行高 {row_h:.1}）"
    );
    ed.update(vcx, |e, _| {
        let _ = e.sync_sticky(h2_next, 400.0);
    });
    assert_eq!(chain_lines(&ed, vcx), vec![0, h2], "top 恰过标题块 → 入链（块域精确）");
}

/// C1#9：无标题空文档/纯文本 → 链恒空、sticky_px=0。
#[gpui::test]
fn sticky_noop_on_heading_free_doc(cx: &mut TestAppContext) {
    let text = "只有正文段落，没有任何标题。\n".repeat(30);
    {
        let (_host, ed, _v, vcx) = mount_and_draw(cx, &text, 0.);
        ed.update(vcx, |e, _| {
            let _ = e.sync_sticky(60.0, 400.0);
        });
        assert!(ed.read_with(vcx, |e, _| e.sticky_chain()).is_empty(), "无标题 → 空链");
        assert_eq!(ed.read_with(vcx, |e, _| e.sticky_px()), 0.0, "无标题 → sticky_px=0");
    }
    {
        let (_host, ed, _v, vcx) = mount_and_draw(cx, "", 0.);
        ed.update(vcx, |e, _| {
            let _ = e.sync_sticky(0.0, 400.0);
        });
        assert!(ed.read_with(vcx, |e, _| e.sticky_chain()).is_empty(), "空文档 → 空链");
        assert_eq!(ed.read_with(vcx, |e, _| e.sticky_px()), 0.0, "空文档 → sticky_px=0");
    }
}

/// C1#5：量程——底部最大滚动 offset = 无 sticky 基线 + sticky_px（内容下移全数计入）。
/// 真滚动容器 `max_offset().y` 计算含 body py → sticky 激活后多出 sticky_px。
#[gpui::test]
fn sticky_increases_bottom_scroll_extent_by_sticky_px(cx: &mut TestAppContext) {
    let mut text = String::from("# 长文档\n");
    text.push_str(&long_body(30, "体"));
    let (_host, ed, vhand, vcx) = mount(cx, &text, 0.);
    vcx.simulate_resize(size(px(620.), px(300.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    // 此刻在顶部，h1 未被钉 → sticky_px=0 → 基线 max0。
    let max_base = f32::from(vhand.max_offset().y);
    assert!(max_base > 200., "夹具前提：内容远超视口（max={max_base:.0}）");
    assert_eq!(ed.read_with(vcx, |e, _| e.sticky_px()), 0.0, "顶部 h1 未被钉 → 基线");
    // 滚进正文深处 → 链激活 → body py 增大 → max_offset 多出 sticky_px。
    vhand.set_offset(gpui::point(px(0.), px(-260.)));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let sticky_px = ed.read_with(vcx, |e, _| e.sticky_px());
    assert!(sticky_px > 0., "滚入正文后应出现钉头（sticky_px={sticky_px}）");
    let max_sticky = f32::from(vhand.max_offset().y);
    assert!(
        (max_sticky - max_base - sticky_px).abs() < 2.0,
        "底部最大 offset = 无 sticky 基线 + sticky_px（{max_base} → {max_sticky}，sticky_px={sticky_px}）"
    );
}

/// C1#7（pad 链主回归，最关键）：sticky 激活后 `scroll_to_line(h2)` → 目标块顶精确
/// 落内容顶，`top_source_line()` == h2 行（无 ±sticky_px 漂移）。
#[gpui::test]
fn sticky_scroll_to_heading_no_drift(cx: &mut TestAppContext) {
    let mut text = String::from("# 甲 顶层\n");
    text.push_str(&long_body(2, "甲"));
    text.push_str("## 乙 中层\n");
    text.push_str(&long_body(6, "乙"));
    text.push_str("### 丙 底层\n");
    text.push_str(&long_body(2, "丙"));
    let pad = 8.0; // = LIVE_BODY_PAD_Y 口径
    let (_host, ed, vhand, vcx) = mount(cx, &text, pad);
    vcx.simulate_resize(size(px(620.), px(400.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        // 用真实布局宽建全带帧注入（供 scroll_to_line 读精确 block_top）。
        let width = f32::from(window.viewport_size().width).max(1.);
        let f = build_frame(ed.read(cx), window, px(width), (0., 999_999.));
        ed.update(cx, |e, _| {
            *e.rd.borrow_mut().frame.borrow_mut() = Some(std::rc::Rc::new(f));
        });
        let _ = window.draw(cx);
    });
    let h2 = 3usize; // `## 乙` = 1(甲标题)+2(甲体)=3
    // 先滚到「乙」body 深处 → sticky 激活（链非空）。
    vhand.set_offset(gpui::point(px(0.), px(-(60. + pad))));
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let sticky_px = ed.read_with(vcx, |e, _| e.sticky_px());
    assert!(sticky_px > 0., "夹具前提：sticky 应激活（{sticky_px}）");
    // 经侧边栏 TOC 等价入口 scroll_to_line(h2)（写宿主 offset，pad=base）。
    vcx.update(|window, cx| {
        ed.update(cx, |e, _| e.scroll_to_line(h2, window));
    });
    // 读写入的 offset → 换算 local_top（= -offset.y - base pad）→ 推入 viewport_top。
    let local_top = (-f32::from(vhand.offset().y)) - pad;
    ed.update(vcx, |e, _| e.set_viewport_top(local_top));
    let top = ed.read_with(vcx, |e, _| e.top_source_line());
    assert_eq!(top, Some(h2), "同步跳转落到 h2 块顶 = 内容顶（top_source_line 无漂移）");
}
