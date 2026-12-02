//! PDF 阅读器子模块：分页页排（`!grid_mode && page_mode != Continuous`）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`render_pdf_pages_paged` 被 mod 入口
//! 调用，升 `pub(super)`。

use super::super::*;
use super::overlays::{
    image_select_frame_color, search_active_color, search_hit_color, selection_color,
};
use gpui::prelude::FluentBuilder as _;

impl PdfViewer {
    /// 已加载正文的**分页页排**（`!grid_mode && page_mode != Continuous`）：与
    /// [`Self::render_pdf_pages`] 同构的滚动容器，但卡片按 [`PagedLayout::cell_rect`]×zoom
    /// 绝对定位——双页 = 每行并排 2 页（页高 ≤ 视口），行按页高堆叠。
    /// 布局由 `ensure_window` 每帧以 zoom=1（fit）口径算入 [`Self::paged_layout_cell`]，
    /// 本函数读上一帧布局并统一乘 `zoom` 显示；可见页区间经
    /// [`crate::pdf::layout::paged_render_window`]（负偏移，换算回布局坐标 ÷zoom）→
    /// 视口相交的**全可见行**（行中自由滚动可同时看到上下两行）± 1 行缓冲的连续页下标区间。
    /// **Facing = 连续自由滚动 + 2-up**：滚动语义与连续一致（不再逐行步进/吸附、不再
    /// 「绝不露下一行」）。连续阅读专属的 `page_tops`/`total_height` 在分页模式下**不再用于
    /// 定位**（存续，仅调度侧 keep_window 兜底派图）。`pdf-pages` 容器宽 = `spread_max × zoom`
    /// ——行内居中由 `cell_rect` 的 `left_pad` 内建（不再 `justify_center`，防双重居中）；
    /// spread > 视口时横向溢出自然出现。
    pub(super) fn render_pdf_pages_paged(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        page_width: f32,
        page_bg: Hsla,
        page_border: Hsla,
    ) -> gpui::AnyElement {
        // 无布局快照（连续模式/尚未装配）→ 安全走连续兜底渲染。
        // O(1) Arc 快照（不再整份 clone 5×O(rows) 向量；guard 在语句末即放，后续 &mut self 调用无冲突）。
        let Some(layout) = self
            .paged_layout_cell
            .borrow()
            .as_ref()
            .map(std::sync::Arc::clone)
        else {
            return self.render_pdf_pages(window, cx, page_width, page_bg, page_border);
        };
        // PagedLayout 以 zoom=1（fit）口径：显示几何统一乘 zoom（均匀缩放）。
        let zoom = self.zoom.max(0.01);
        let total = layout.total_height * zoom;
        let spread = (layout.spread_max * zoom).max(1.0);
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        // 可见行换算回布局坐标：内容显示 = 布局 × zoom → 布局滚动偏移 = 显示偏移 / zoom
        // （first_visible_row 用「负偏移」，视口顶内容 y = −scroll_y）。换算 = `paged_scroll_fit`
        // （包4 4c 单源；`-scroll_y` 即旧 `offset` 的未夹输入，helper 内 `.max(0.0)` 同位）。
        let (scroll_y_fit, vh_fit) =
            paged_scroll_fit(f32::from(-self.scroll.offset().y), viewport_h, zoom);

        let mut cards: Vec<gpui::AnyElement> = Vec::new();
        // **body 恒渲染（Folio 忠实重构 2026-11-30）**：同连续路径——分页 body 卡**永不抑制**，
        // 下层最终布局照常物化渲染（base/瓦片由常态调度预取，切换覆盖层揭示时已就绪），
        // 单影由不透明覆盖层保证；`#pdf-pages` 宽=spread/高=total 占位不变、滚动条量程不变。
        if layout.rows > 0 {
            // 连续自由滚动语义：视口相交的**全可见行**（行中位压到的下一行也算）± 1 行缓冲
            // 全部物化。行中停位可同时看到上下两行——旧的「只渲首行 r0、绝不露下一行」观感
            // 被本条取代（bug 1 由全可见行窗消除）。机械 / 底图缓冲由 A 线 ±PAGED_WINDOW_ROWS
            // 行调度兜底，此处 RENDER_BUF_ROWS=1 仅保「显示行都有卡」。
            const RENDER_BUF_ROWS: usize = 1;
            if let Some((start, end)) = crate::pdf::layout::paged_render_window(
                &layout,
                scroll_y_fit,
                vh_fit,
                self.dims.len(),
                RENDER_BUF_ROWS,
            ) && start <= end
            {
                // 预取可见页文本层/图片盒（与连续阅读同节奏懒加载）。
                if !self.prev_fast {
                    self.prefetch_texts(start, end);
                    self.prefetch_images(start, end);
                }
                // P2 选区 / P3 检索 / 图片描框：与连续阅读同口径（本切片命中/视觉
                // 对齐随 S5b 再精修到 cell_rect_zoom；位图密度暂用既有 page_width）。
                let selection = self.selection();
                let sel_color = selection_color(cx);
                let hit_color = search_hit_color(cx);
                let active_color = search_active_color();
                let searching = !self.search_query.trim().is_empty();
                let img_color = image_select_frame_color(cx);
                let scale_factor = window.scale_factor();
                cards = self.build_visible_page_cards(
                    start,
                    end,
                    page_width,
                    scale_factor,
                    viewport_h,
                    self.wrap_width(window, page_width),
                    selection,
                    sel_color,
                    searching,
                    hit_color,
                    active_color,
                    img_color,
                    page_bg,
                    page_border,
                    Some(layout.as_ref()),
                );
            }
        }

        let content = div()
            .id("pdf-pages")
            .debug_selector(|| "pdf-pages".into())
            .relative()
            .w(px(spread))
            .h(px(total))
            .children(cards);

        // 与连续阅读同构的滚动容器（分页复用阅读 scroll；滚动语义同连续自由滚动）。
        div()
            .id("pdf-scroll")
            .debug_selector(|| "pdf-scroll".into())
            .size_full()
            .overflow_y_scroll()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            // 文本层交互钩子同连续（P2 命中在 S5b 改分页几何，先保持挂载语义不破坏）。
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .id("pdf-column-wrap")
                    .w_full()
                    .min_w(px(spread))
                    // 行内居中已由 cell_rect 的 left_pad 内建 → 不 justify_center（防双重居中）；
                    // spread 超视口时 wrap 宽于视口 → 横向溢出自然出现。
                    .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
                    .child(content),
            )
            .into_any_element()
    }
}
