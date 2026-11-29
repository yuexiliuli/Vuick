//! PDF 阅读器子模块：选中文字后的操作菜单浮层（复制 / 高亮 / 删除线 / 下划线）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`sel_card_element` 被 mod 入口调用，
//! 升 `pub(super)`；菜单项构建 `sel_card_item` 仅本模块内用，保持私有。

use super::super::*;
use gpui::prelude::FluentBuilder as _;

impl PdfViewer {
    /// Phase B1：选中文字后的操作菜单浮层（有选中弹卡时返回 `Some`）。沿用
    /// `note_card` / `image_edit_card` 的 `deferred(anchored(Window))` 约定（逃逸滚动
    /// 容器裁剪/命中）：锚定在**松开鼠标处**（窗口坐标，同右键菜单「点在哪出在哪」），
    /// 越界 `snap_to_window_with_margin` 夹回窗口；点卡片外（`on_mouse_down_out`）关闭。
    /// 菜单形式（一行一项，同右键 `PopupMenu`）—— 复制 / 高亮 / 删除线 / 下划线。
    pub(super) fn sel_card_element(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let card_state = self.sel_card?;
        use gpui::{
            Anchor, AnchoredPositionMode, Edges, InteractiveElement, IntoElement, ParentElement,
        };
        let colors = ui::theme::Theme::global(cx).colors;
        let ed = cx.entity();
        let colors_fg: gpui::Hsla = colors.fg.into();
        let dark = ui::theme::Theme::global(cx).is_dark();
        let popover_bg: gpui::Hsla = colors.popover_bg.into();

        // 每一行菜单项：hover 底色 + 点击回调（捕获各自的注释类型 / 关闭动作）。
        let copy_item = Self::sel_card_item(
            "pdf-sel-card-copy",
            "复制",
            colors_fg,
            popover_bg,
            cx,
            |this: &mut PdfViewer, _: &gpui::ClickEvent, window, cx| {
                this.copy_selection(window, cx);
                // 复制不清选区（可反复复制）；仅收卡。
                this.close_sel_card(cx);
            },
        );
        let hl_item = Self::sel_card_item(
            "pdf-sel-card-highlight",
            "高亮",
            colors_fg,
            popover_bg,
            cx,
            |this: &mut PdfViewer, _: &gpui::ClickEvent, _w, cx| {
                this.annotate_selection(AnnotKind::Highlight, cx);
            },
        );
        let st_item = Self::sel_card_item(
            "pdf-sel-card-strike",
            "删除线",
            colors_fg,
            popover_bg,
            cx,
            |this: &mut PdfViewer, _: &gpui::ClickEvent, _w, cx| {
                this.annotate_selection(AnnotKind::Strikeout, cx);
            },
        );
        let ul_item = Self::sel_card_item(
            "pdf-sel-card-underline",
            "下划线",
            colors_fg,
            popover_bg,
            cx,
            |this: &mut PdfViewer, _: &gpui::ClickEvent, _w, cx| {
                this.annotate_selection(AnnotKind::Underline, cx);
            },
        );

        // 选区弹卡壳：走 ui::glass_card——Solid(popover_bg) 底、PopoverDouble 双影逐值 =
        // 原黑 hsla 0.18@12 + 0.12@4、Pg(4,2) = 原 flex_col+p4+gap_y2；id/debug_selector/
        // on_mouse_down_out/occlude 宿主交互与 min_w120 补挂留在原位。
        let card = ui::glass_card(
            &colors,
            dark,
            ui::GlassCardBg::Solid(popover_bg),
            ui::CardShellShadow::PopoverDouble,
            ui::CardShellRadius::Lg,
            ui::CardShellPad::Pg(px(4.), px(2.)),
            None,
        )
        .id("pdf-sel-card")
        .debug_selector(|| "pdf-sel-card".into())
        // 点卡片外任意处 → 关闭（浮层内点击不外发，不误关；K15 事件互斥）。
        .on_mouse_down_out(move |_: &gpui::MouseDownEvent, _w, cx| {
            let ed = ed.clone();
            ed.update(cx, |e, cx| e.close_sel_card(cx));
        })
        .occlude()
        .min_w(px(120.))
        .child(copy_item)
        .child(hl_item)
        .child(st_item)
        .child(ul_item);

        Some(
            gpui::deferred(
                gpui::anchored()
                    .position_mode(AnchoredPositionMode::Window)
                    .anchor(Anchor::TopLeft)
                    .position(card_state.pos)
                    .snap_to_window_with_margin(Edges::all(px(8.)))
                    .child(card),
            )
            .with_priority(100)
            .into_any_element(),
        )
    }

    /// 选中菜单里的一行操作项（id/debug_selector 供测试定位）。
    #[allow(clippy::too_many_arguments)] // 四色 + 回调，与 toc_item_frame 同构
    fn sel_card_item<F>(
        id: &'static str,
        label: &'static str,
        colors_fg: gpui::Hsla,
        popover_bg: gpui::Hsla,
        cx: &mut Context<PdfViewer>,
        handler: F,
    ) -> gpui::AnyElement
    where
        F: Fn(&mut PdfViewer, &gpui::ClickEvent, &mut Window, &mut Context<PdfViewer>) + 'static,
    {
        let id2 = id;
        div()
            .id(gpui::ElementId::from(id))
            .debug_selector(move || id2.into())
            .w_full()
            .h(px(28.))
            .px_2()
            .rounded_sm()
            .flex()
            .items_center()
            .cursor(gpui::CursorStyle::PointingHand)
            .text_size(px(12.5))
            .text_color(colors_fg)
            .hover(|style| style.bg(popover_bg.opacity(0.5)))
            .active(|style| style.bg(popover_bg.opacity(0.8)))
            .on_click(cx.listener(handler))
            .child(label)
            .into_any_element()
    }
}