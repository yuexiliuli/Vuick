//! PDF 阅读器子模块：网格顶栏（全选/清空/退出 + 删除·拆分·提取·合并·旋转计数按钮）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`render_grid_toolbar` 被 grid 子模块
//! 调用，升 `pub(super)`；按钮/分隔线仅本模块内用，保持私有。

use super::super::*;
use gpui::prelude::FluentBuilder as _;

impl PdfViewer {
    /// wave5 网格顶栏（`pdf-grid-toolbar`）：左组「全选 / 清空选择 / 退出网格」始终可用；
    /// 右组「删除 / 拆分 / 提取 / 合并」带选中计数 badge（如 `删除(3)`），无选中时置灰禁用。
    /// wave8：四个操作按钮已接线（确认框/文件选择 → `grid_apply_*` seam）。颜色全部走
    /// theme 语义（内容色 `ColorScheme` + 外壳 `ChromeColors`，禁裸色）。
    pub(super) fn render_grid_toolbar(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = ui::theme::Theme::global(cx);
        let colors = theme.colors;
        let chrome = theme.chrome;
        let fg: gpui::Hsla = colors.fg.into();
        let fg_disabled: gpui::Hsla = colors.fg_disabled.into();
        let hover_bg: gpui::Hsla = colors.selected_bg.into();
        let bar_bg: gpui::Hsla = chrome.bar_bg.into();
        let hairline: gpui::Hsla = chrome.hairline.into();
        let count = self.grid_selected_count();
        let has_sel = count > 0;

        div()
            .id("pdf-grid-toolbar")
            .debug_selector(|| "pdf-grid-toolbar".into())
            .h(px(GRID_TOOLBAR_H))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .bg(bar_bg)
            .border_b_1()
            .border_color(hairline)
            // 左组：全选 / 清空选择（始终可用；清空对空集幂等）。
            .child(Self::grid_tool_button(
                "pdf-grid-tool-select-all",
                "全选".into(),
                true,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, _w: &mut Window, cx| {
                    this.grid_select_all(cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-clear",
                "清空选择".into(),
                true,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, _w: &mut Window, cx| {
                    this.grid_clear_selection(cx);
                })),
            ))
            // 分隔 + 退出网格（= toggle 退出：回单列阅读、不定位）。
            .child(Self::grid_tool_divider(hairline))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-exit",
                "退出网格".into(),
                true,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, _w: &mut Window, cx| {
                    this.set_grid_mode(false, cx);
                })),
            ))
            // 右推第二组：页操作（wave8 已接线：确认框/文件选择 → grid_apply_* seam；
            // 无选中禁用，handler 内再兜底空选中早退）。
            .child(div().flex_1())
            // 旋转（切3）：非破坏性不弹确认框 → 直接快照选中集调 seam（可 Ctrl+Z 撤销）。
            .child(Self::grid_tool_button(
                "pdf-grid-tool-rotate-left",
                "⟲ 左转".into(),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, _w: &mut Window, cx| {
                    let pages: Vec<usize> = this.grid_selected.iter().copied().collect();
                    this.grid_apply_rotate(pages, -1, cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-rotate-right",
                "⟳ 右转".into(),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, _w: &mut Window, cx| {
                    let pages: Vec<usize> = this.grid_selected.iter().copied().collect();
                    this.grid_apply_rotate(pages, 1, cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-delete",
                format!("删除({count})"),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, window, cx| {
                    this.grid_delete_clicked(window, cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-split",
                format!("拆分({count})"),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, window, cx| {
                    this.grid_split_clicked(window, cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-extract",
                format!("提取({count})"),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, window, cx| {
                    this.grid_extract_clicked(window, cx);
                })),
            ))
            .child(Self::grid_tool_button(
                "pdf-grid-tool-merge",
                format!("合并({count})"),
                has_sel,
                fg,
                fg_disabled,
                hover_bg,
                cx,
                Some(Box::new(|this: &mut PdfViewer, window, cx| {
                    this.grid_merge_clicked(window, cx);
                })),
            ))
            .into_any_element()
    }

    /// 单个网格顶栏按钮：可用态挂 hover 基底 + 点击回调，禁用态只呈现置灰（不发事件、不
    /// hover）。`on_click` 携带 `&mut Window`（wave8 接线需弹原生确认框/文件框）。
    /// `debug_selector` 带可用态后缀（`-on`/`-off`），供 headless 测试断 UI 呈现。
    fn grid_tool_button(
        selector: &'static str,
        label: String,
        enabled: bool,
        fg: Hsla,
        fg_disabled: Hsla,
        hover_bg: Hsla,
        cx: &mut Context<Self>,
        on_click: Option<Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>>,
    ) -> gpui::AnyElement {
        let state = if enabled { "on" } else { "off" };
        div()
            .id(selector)
            .debug_selector(move || format!("{selector}-{state}"))
            .h(px(24.))
            .px_2()
            .rounded_md()
            .cursor(gpui::CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(2.))
            .text_size(px(13.))
            .text_color(if enabled { fg } else { fg_disabled })
            .when(enabled, |this| this.hover(|this| this.bg(hover_bg)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    if !enabled {
                        return;
                    }
                    if let Some(f) = &on_click {
                        f(this, window, cx);
                    }
                }),
            )
            .child(label)
            .into_any_element()
    }

    /// 顶栏竖向分隔发丝线。
    fn grid_tool_divider(hairline: Hsla) -> gpui::AnyElement {
        div()
            .mx_1()
            .w(px(1.))
            .h(px(16.))
            .bg(hairline)
            .into_any_element()
    }
}