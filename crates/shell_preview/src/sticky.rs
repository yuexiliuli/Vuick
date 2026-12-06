//! 阅读面 Sticky Scroll 的 **band 渲染元素**（设计 A2，WyEditor 元素树路径·连续滚动档）。
//!
//! [`MdStickyBand`] 是自绘 `CustomElement`（`id()` 返回 `None` → 无内置 hitbox →
//! 不拦鼠标、不抢焦点，事件透传给下层滚动容器，仓库固化不变式），absolute 叠在三个
//! 宿主面（`#editor-area` / `#preview-md-wy` / `#fullscreen-preview`）滚动容器顶部，
//! 画标题祖先链条带（opaque 阅读背景 + 逐行文本 + 下沿 0.5px 主题发丝线）；**行点击**
//! 经 `window.insert_hitbox`（先例 link_grips / resize_grips）+ `stop_propagation`
//! 调 `WyEditor::scroll_to_line(heading.src_line)`（侧边栏 TOC 同入口，toc.rs:602-608）。
//!
//! 数据流：宿主每帧 `drive_wy_host` 已先调 `WyEditor::sync_sticky(local_top, view_h)`
//! 算好**本帧链**并缓存 `sticky_px`；本元素 `request_layout` 读 `editor.sticky_px()` 定
//! 高、`prepaint` 读 `sticky_chain()` 定行、`paint` 画 band 背景/文本/发丝线。内容下移
//!（决策 D3）由宿主滚动容器 `#*-body` 的**顶部内衬** `pt(LIVE_BODY_PAD_Y + sticky_px)`
//! 承载（底部钉底不变）——band 自身不改内容偏移（pad 链几何审计见设计 E2：偏移写入
//! pad 恒为 base，视觉下移归 pt）。

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, IntoElement, LayoutId, MouseDownEvent, Pixels, Style, TextAlign, Window,
    point, px, size,
};
use markdown_wysiwyg::WyEditor;

/// band 一条钉头行的命中矩形 + 点击跳回目标源码行（prepaint 记录、paint 注册事件）。
struct StickyHitRow {
    bounds: Bounds<Pixels>,
    hitbox: Hitbox,
    src_line: usize,
}

/// [`MdStickyBand`] 的 prepaint 产物：本帧各钉头行的命中数据（`pub` 因参与
/// `Element` trait 的公开关联类型；字段保持私有）。
pub struct StickyBandPrepaint {
    rows: Vec<StickyHitRow>,
}

/// 阅读面 Sticky 钉头条带（自绘 CustomElement；`id()` → None → 无 hitbox）。
pub struct MdStickyBand {
    editor: gpui::Entity<WyEditor>,
    /// band 不透明背景（= 宿主面板底；主题派生禁裸 rgba）。
    panel_bg: gpui::Hsla,
    /// 行文本前景（= 宿主正文字色；主题派生禁裸 rgba）。
    text_fg: gpui::Hsla,
}

impl IntoElement for MdStickyBand {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for MdStickyBand {
    type RequestLayoutState = ();
    type PrepaintState = StickyBandPrepaint;

    fn id(&self) -> Option<ElementId> {
        // 关键不变式：无 id → 元素本身不注册 hitbox → 不拦鼠标、不抢焦点；只有行级
        // 显式 hitbox（prepaint 插入）参与命中（滚动/点击透传到下层滚动容器）。
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // absolute 叠层：钉在宿主容器内容盒顶部、left/right 铺满；高 = 本帧钉头占高
        // （0 → 不画）。不参与 flex 排版（否则作为静态 item 会把滚动面板挤下去并占掉
        // sticky_px）。bottom 留 Auto（高度由 size.height 定）。
        let h = self.editor.read(cx).sticky_px();
        let zero = gpui::Length::Definite(gpui::DefiniteLength::Absolute(
            gpui::AbsoluteLength::from(px(0.)),
        ));
        let mut style = Style::default();
        style.position = gpui::Position::Absolute;
        style.inset = gpui::Edges {
            top: zero.clone(),
            right: zero.clone(),
            left: zero,
            bottom: gpui::Length::Auto,
        };
        style.size.height = gpui::Length::Definite(gpui::DefiniteLength::Absolute(
            gpui::AbsoluteLength::from(px(h)),
        ));
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let chain = self.editor.read(cx).sticky_chain();
        let row_h = self.editor.read(cx).sticky_row_h();
        let rows = chain
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let b = Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(i as f32 * row_h)),
                    size(bounds.size.width, px(row_h)),
                );
                let hitbox = window.insert_hitbox(b, HitboxBehavior::Normal);
                StickyHitRow { bounds: b, hitbox, src_line: row.src_line }
            })
            .collect();
        StickyBandPrepaint { rows }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if prepaint.rows.is_empty() {
            return;
        }
        // 1) 不透明 band 底（整带）——opaque 盖住内容下移后空出的顶部带。
        window.paint_quad(gpui::fill(bounds, self.panel_bg));
        // 2) 逐行文本：与阅读列左缘对齐 + 按标题级缩进；主题 fg；字体/字号 = 阅读正文。
        let chain = self.editor.read(cx).sticky_chain();
        let row_h = self.editor.read(cx).sticky_row_h();
        let fs = self.editor.read(cx).body_font_size();
        let font = self.editor.read(cx).body_font();
        // 阅读列在 band 局部坐标中的左缘（窗口坐标换算）：band bounds 与滚动容器同
        // 左缘 → `col_x_win - bounds.left()` = 宿主 body 侧边距 + 居中列水平移位。
        let col_x = self
            .editor
            .read(cx)
            .reading_column_screen()
            .map(|(x, _)| (x - f32::from(bounds.origin.x)).max(0.))
            .unwrap_or(0.);
        // 缩进基宽：一级 ≈ 一个汉字字宽（阅读面标题按级缩进的 toc 视觉语义，决策 D6）。
        let indent_px = fs * 0.9;
        for (i, row) in chain.iter().enumerate() {
            let indent = (row.level.saturating_sub(1)) as f32 * indent_px;
            let run: [gpui::TextRun; 1] = [gpui::TextRun {
                len: row.text.len(),
                font: font.clone(),
                color: self.text_fg,
                ..Default::default()
            }];
            let line = window
                .text_system()
                .shape_line(row.text.clone(), px(fs), &run, None);
            let _ = line.paint(
                point(px(col_x + indent), bounds.origin.y + px(i as f32 * row_h)),
                px(row_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        // 3) 整带下沿 0.5px 主题 border 发丝线（钉头 ↘ 内容，不覆盖内容）。
        let nav_colors = ui::theme::Theme::global(cx).colors;
        let border_col: gpui::Hsla = nav_colors.border.into();
        window.paint_quad(gpui::fill(
            Bounds::new(
                point(bounds.origin.x, bounds.bottom() - px(0.5)),
                size(bounds.size.width, px(0.5)),
            ),
            border_col,
        ));
        // 4) 行级 hand 光标 + 点击跳回（注册 `on_mouse_event`，gpui 只允许 paint 期）。
        //    命中用 `bounds.contains`（确定性，不受输入模态影响）；跳回后 `stop_propagation`
        //    防点击落到下层滚动容器（如 live 容器「点空白→光标到末尾」转发）。
        let hits: Vec<(Bounds<Pixels>, usize)> = prepaint
            .rows
            .iter()
            .map(|r| (r.bounds, r.src_line))
            .collect();
        for row in &prepaint.rows {
            window.set_cursor_style(CursorStyle::PointingHand, &row.hitbox);
        }
        let editor = self.editor.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if !phase.bubble() || event.button != gpui::MouseButton::Left {
                return;
            }
            for (b, src_line) in &hits {
                if b.contains(&event.position) {
                    editor.update(cx, |e, c| {
                        e.scroll_to_line(*src_line, window);
                        c.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
            }
        });
    }
}

/// 构建 Sticky band 叠层（三个宿主面共用，仿 `zoom_overlay` 单一实现三处引用；挂载在
/// 滚动容器之后、`zoom_overlay` 之下）。`panel_bg`/`text_fg` 为宿主 chrome 主题派生色，
/// 传入即与正文背景/文字连续（band 自身不读宿主模型）。
pub fn sticky_overlay(
    editor: &gpui::Entity<WyEditor>,
    panel_bg: gpui::Hsla,
    text_fg: gpui::Hsla,
) -> gpui::AnyElement {
    MdStickyBand { editor: editor.clone(), panel_bg, text_fg }.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AppContext as _, InteractiveElement as _, Modifiers, ParentElement as _, Render,
        ScrollDelta, ScrollWheelEvent, StatefulInteractiveElement as _, Styled as _,
        TestAppContext, VisualTestContext, Window, point, px, size,
    };

    /// band 测试宿主：真实可滚动容器（`track_scroll`）+ band 兄弟叠层（对齐生产三宿主面
    /// 结构：`relative overflow_hidden` 容器内 = 滚动面板 + band 叠层）。
    struct BandHost {
        ed: gpui::Entity<WyEditor>,
        vhand: gpui::ScrollHandle,
        pad: f32,
        panel_bg: gpui::Hsla,
        text_fg: gpui::Hsla,
    }
    impl Render for BandHost {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let local_top = (-self.vhand.offset().y).max(gpui::px(0.)).as_f32() - self.pad;
            self.ed.update(cx, |e, _| {
                e.sync_sticky(local_top, window.viewport_size().height.as_f32());
            });
            let sticky_px = self.ed.read(cx).sticky_px();
            let scroll = gpui::div()
                .id("band-scroll")
                .w_full()
                .h_full()
                .overflow_y_scroll()
                .track_scroll(&self.vhand)
                .child(
                    gpui::div()
                        .id("band-body")
                        .w_full()
                        .pt(px(self.pad + sticky_px))
                        .pb(px(self.pad))
                        .child(self.ed.clone()),
                );
            gpui::div()
                .id("band-root")
                .size_full()
                .relative()
                .overflow_hidden()
                .bg(self.panel_bg)
                .child(scroll)
                .child(sticky_overlay(&self.ed, self.panel_bg, self.text_fg))
        }
    }

    fn band_mount<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
        pad: f32,
        panel_bg: gpui::Hsla,
        text_fg: gpui::Hsla,
    ) -> (
        gpui::Entity<BandHost>,
        gpui::Entity<WyEditor>,
        gpui::ScrollHandle,
        &'a mut VisualTestContext,
    ) {
        let vhand = gpui::ScrollHandle::new();
        let (host, vcx) = cx.add_window_view(|window, cx| {
            let ed = cx.new(|cx| WyEditor::new(window, cx).with_text(text));
            ed.update(cx, |e, _| e.set_host_scroll(Some(vhand.clone()), pad));
            BandHost { ed, vhand: vhand.clone(), pad, panel_bg, text_fg }
        });
        let ed = host.read_with(vcx, |h, _| h.ed.clone());
        (host, ed, vhand, vcx)
    }

    fn long_body(n: usize, tag: &str) -> String {
        (0..n)
            .map(|i| format!("段落 {tag}-{i}：这是第 {i} 段的正文内容，用于让章节有足够的块深度。\n"))
            .collect()
    }

    /// 建立「滚入深层 body → 链激活 [h1,h2,h3]」的 band 场景，返回
    /// (host, ed, vhand, vcx, row_h, chain)。
    fn into_deep_chain(
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<BandHost>,
        gpui::Entity<WyEditor>,
        gpui::ScrollHandle,
        &mut VisualTestContext,
        f32,
        Vec<markdown_wysiwyg::StickyRow>,
    ) {
        // band 配色取**主题色板**（ColorScheme::light，纯函数；测试用真值确定）。
        let scheme = ui::theme::ColorScheme::light();
        let panel_bg = scheme.surface.into();
        let text_fg = scheme.fg.into();
        let text = String::from("# 甲 顶层\n")
            + &long_body(1, "甲")
            + "## 乙 中层\n"
            + &long_body(1, "乙")
            + "### 丙 底层\n"
            + &long_body(12, "丙");
        let (host, ed, vhand, vcx) = band_mount(cx, &text, 0.0, panel_bg, text_fg);
        vcx.simulate_resize(size(px(620.), px(400.)));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // 滚到「丙」body 深处（offset 向下 300px）→ 链 = [h1,h2,h3]。
        vhand.set_offset(gpui::point(px(0.), px(-300.)));
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let chain = ed.read_with(vcx, |e, _| e.sticky_chain());
        assert!(chain.len() >= 3, "夹具前提：滚入深层 → 链 ≥ [h1,h2,h3]（{chain:?}）");
        let row_h = ed.read_with(vcx, |e, _| e.sticky_row_h());
        (host, ed, vhand, vcx, row_h, chain)
    }

    /// C1#10：band 元素 `id()` 返回 None（无内置 hitbox → 不拦鼠标、不抢焦点）。
    #[gpui::test]
    fn band_has_no_element_id(cx: &mut TestAppContext) {
        let scheme = ui::theme::ColorScheme::light();
        let (_host, ed, _vhand, _vcx) =
            band_mount(cx, "", 0.0, scheme.surface.into(), scheme.fg.into());
        let band = MdStickyBand {
            editor: ed.clone(),
            panel_bg: scheme.surface.into(),
            text_fg: scheme.fg.into(),
        };
        assert!(band.id().is_none(), "band 元素无 id → 无内置 hitbox → 不拦鼠标/不抢焦点");
    }

    /// C1#10：滚轮落在 band 区域 → 滚动**穿透到下层容器**（band 行 hitbox 为
    /// `HitboxBehavior::Normal`，`should_handle_scroll` 仍命中滚动容器 → 不吞滚）。
    #[gpui::test]
    fn band_does_not_swallow_scroll(cx: &mut TestAppContext) {
        let (_host, _ed, vhand, vcx, row_h, _chain) = into_deep_chain(cx);
        // 指针移到 band 行 0（band-root 铺满窗口 → 窗口坐标即 band 局部，起始于 (0,0)）。
        let over_band = point(px(40.), px(row_h / 2.));
        vcx.simulate_mouse_move(over_band, None::<gpui::MouseButton>, Modifiers::default());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let before = f32::from(vhand.offset().y);
        vcx.simulate_event(ScrollWheelEvent {
            position: over_band,
            delta: ScrollDelta::Pixels(point(px(0.), px(-160.))),
            modifiers: Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        let after = f32::from(vhand.offset().y);
        assert!(
            after < before,
            "band 区域滚轮应穿透到滚动容器（before={before:.0} after={after:.0}）"
        );
    }

    /// C1#6：点击 band 行 → 跳回该标题（`top_source_line` == 该行）、链缩为其祖先。
    #[gpui::test]
    fn band_row_click_jumps_back_and_chain_collapses(cx: &mut TestAppContext) {
        let (_host, ed, vhand, vcx, row_h, chain) = into_deep_chain(cx);
        // 链 [h1, h2, h3]（行 0=最外层祖先、行 1=中层 h2）；点击第 2 行（下标 1 = h2）。
        let h2 = chain[1].src_line;
        assert!(chain[0].level < chain[1].level, "夹具前提：链外层→内层（{chain:?}）");
        let click = point(px(40.), px(row_h * 1.5));
        vcx.simulate_mouse_move(click, None::<gpui::MouseButton>, Modifiers::default());
        vcx.simulate_click(click, Modifiers::default());
        let local_top = -f32::from(vhand.offset().y);
        ed.update(vcx, |e, _| e.set_viewport_top(local_top));
        let top = ed.read_with(vcx, |e, _| e.top_source_line());
        assert_eq!(top, Some(h2), "点击 band 行 → scroll_to_line(h2) 落内容顶");
        // 下一帧（镜像 drive_wy_host）重算链 → 缩为其祖先 [h1]（h2 已到内容顶不钉）。
        ed.update(vcx, |e, _| {
            let _ = e.sync_sticky(local_top, 400.);
        });
        let chain2 = ed.read_with(vcx, |e, _| e.sticky_chain());
        assert!(
            chain2.len() == 1 && chain2[0].src_line == chain[0].src_line,
            "跳回后链缩为其祖先 [h1]（实 {chain2:?}）"
        );
    }

    /// C1#8：band 配色全来自主题（无裸 rgba）——构造检查：生产代码（`#[cfg(test)]` 之前
    /// 段）无裸色字面量（band 底/文色为传入的宿主主题派生色、发丝线取
    /// `Theme::global(cx).colors.border`）。
    #[test]
    fn band_uses_theme_colors_no_bare_rgba() {
        let src = include_str!("sticky.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        let bare = prod
            .lines()
            .filter(|l| l.contains("rgb(") || l.contains("rgba("))
            .collect::<Vec<_>>();
        assert!(bare.is_empty(), "band 生产代码不应含裸色字面量（配色全部来自主题）: {bare:?}");
    }
}

