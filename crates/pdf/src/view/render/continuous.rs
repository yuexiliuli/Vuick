//! PDF 阅读器子模块：单列连续页列（页卡构建 + 页列 DOM 虚拟化滚动容器）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`build_visible_page_cards` /
//! `render_pdf_pages` 被 paged 子模块与 mod 入口调用，升 `pub(super)`。

use super::super::*;
use super::overlays::*;
use super::{placeholder_bg_element, placeholder_paper_bg, tiles_layer_allowed};
use gpui::StyledImage as _;
use gpui::prelude::FluentBuilder as _;

impl PdfViewer {
    /// 把「可视窗口内 [start, end] 的页」逐个铺成**绝对定位**的页卡片列表
    /// （页列虚拟化的核心，被 [`Render::render`] 的已加载分支调用）。
    ///
    /// 每页：按显示密度 1:1 取瓦片，算出位图→CSS 的分轴缩放（`pt_to_local` 同源，
    /// 瓦片与文本高亮逐像素对齐）；三层合成——底图（封面→中清→缩略图，先瞬时锐化
    /// 铺满首屏、占位兜底）→ 瓦片（逐片绝对定位、opaque 覆盖底图）→ 选区/检索高亮。
    /// 卡片自身保持 `absolute` 定位（页列虚拟化的根基，⚠️ 不可改 `.relative()`）。
    ///
    /// `paged` 为分页页排快照时（非空）：卡片定位/尺寸改由 `cell_rect(page) × zoom`
    /// 提供（双页=每行并排 2 页，行内 contain-fit）；位图密度/瓦片调度的**真源 =
    /// `page_card_display_size` 的卡宽/卡高**（B 线密度已落地：分页 = cell 宽 × zoom 渲染，
    /// 消除按连续 `page_width` 过采样 ~2.3× 线性 / ~5× 像素面积；见本函数下方密度块）。
    #[allow(clippy::too_many_arguments)] // 页卡片上下文互为正交
    pub(super) fn build_visible_page_cards(
        &self,
        start: usize,
        end: usize,
        page_width: f32,
        scale_factor: f32,
        viewport_h: f32,
        wrap_w: f32,
        selection: Option<((usize, usize), (usize, usize))>,
        sel_color: Hsla,
        searching: bool,
        hit_color: Hsla,
        active_color: Hsla,
        img_color: Hsla,
        _page_bg: Hsla,
        page_border: Hsla,
        paged: Option<&PagedLayout>,
    ) -> Vec<gpui::AnyElement> {
        let mut cards: Vec<gpui::AnyElement> = Vec::with_capacity(end - start + 1);
        // 观测探针：整次页列渲染前清零，pass 内逐页累加（本帧挂入的瓦片 img 元素总数，
        // 多页窗 = 各页之和；渲染未跑/无页 = 0）。
        self.obs.last_frame_tiles_drawn.set(0);
        // #1 页卡设备像素网格对齐（去缩放换档「跳一下再归位」pop 本体）：页卡 top 原本是
        // 布局算出的 f32 分数值 → 旧底图（prev_cover，旧密度）被拉伸到分数设备位的卡片，
        // 与新栅格（ceil 整数位图像素）的 PDF→设备映射差 ≤1 设备 px/轴，换档瞬间内容
        // pop ±1px 然后稳。这里把**绘制用** top 先对齐到设备像素网格（`scroll_y` 参与：
        // 容器平移的分数设备位也被吸收；`snap_to_device` 幂等）——旧拉伸与新栅格共享
        // 同一放置网格，映射差归零（或 ≤0.5 设备 px）。只对齐放置矩形，不动 scroll、
        // 不动布局账（`page_tops`/命中链不变，测试读数不受影响）。
        let scroll_y = f32::from(-self.scroll.offset().y);
        for i in start..=end {
            let dim = self.dims[i];
            // 分页页排：卡位/尺寸由唯一显示矩形源 `paged_display_rect` 提供（水平按视口重算
            // 居中、垂直 r.y×zoom）；连续页列沿用 page_tops 定位、卡宽 = page_width。
            let (card_left, card_top_base, card_w, card_h) = if paged.is_some() {
                // 分页页拍：唯一显示矩形源 `paged_display_rect`（水平按视口重算居中——修复
                // zoom<1 时把居中坐标 `r.x` 也乘 zoom 导致的越缩越左偏；垂直沿用 r.y×zoom）。
                match self.paged_display_rect(i) {
                    Some(rect) => (rect.x, rect.y, rect.w, rect.h),
                    None => (
                        0.0,
                        self.page_tops[i],
                        page_width,
                        display_height(dim, page_width),
                    ),
                }
            } else {
                // 连续页列：page_tops 定位、卡宽 = page_width、卡高 = display_height。
                (
                    0.0,
                    self.page_tops[i],
                    page_width,
                    display_height(dim, page_width),
                )
            };
            // P3 设备空间整 rect round（对照 Folio `device_rect` + `image.snap(true)`）：四缘
            // （屏幕空间，含 scroll 平移）一并对齐设备像素网格。既有 top 单缘 snap 只钉住
            // 上缘——x / 右下缘仍是分数设备位，旧拉伸底图（prev_cover 旧密度）与新栅格
            // 「共用同一放置网格」的前提不完整，换档映射差 ≤1 设备 px/轴仍可抖。四缘全量化
            // → 缩放各档页面恒驻同一设备网格，换档重采样零偏移。**密度/瓦片几何仍走未量化
            // `card_w/card_h` 真值**（否则 `tile_ok` 的 1e-4 级密度比对会被 0.5px 宽度量化打断，
            // K113 绘制/几何两账分开）：snap 只改绘制放置矩形，不打滚动/布局账。
            let (snap_left, snap_top_r, snap_right, snap_bottom) =
                crate::pdf::layout::snap_to_device_rect(
                    card_left,
                    card_top_base + scroll_y,
                    card_left + card_w,
                    card_top_base + card_h + scroll_y,
                    scale_factor,
                );
            let top = snap_top_r - scroll_y;
            let card_w_snap = (snap_right - snap_left).max(1.0);
            let card_h_snap = (snap_bottom - snap_top_r).max(1.0);
            // 显示密度参考高 = 页卡显示高（分页 = paged_display_rect.h、连续 = display_height），
            // 与调度侧 `visible_tile_range_axis` 对账同口径；**B 线密度真源**：瓦片/封面密度
            // 改按卡宽（分页 = cell 宽 × zoom）渲染，消除分页按连续 page_width 过采样
            // ~2.3×（线性）/ ~5×（像素面积，本窗口）。
            let disp_h = card_h;
            // 瓦片按显示密度 1:1 渲染；统一设备网格由 `tile_device_rect` 内部按卡宽/卡高推导
            // （位图→CSS 缩放与文本高亮 `pt_to_local` 同源、逐像素对齐的口径不变）。分页卡按
            // 自身宽高（`card_w/h`）缩放——连续时 card_w==page_width、card_h==disp_h，行为不变。
            let scale = render_scale(card_w, scale_factor, dim.0);
            let bmp = page_bitmap_size(dim, scale);
            // 叠加层换算上下文（包1 1e）：本页一次算好（复用上方 `bmp`/`scale`），簇内
            // 全部选区/检索/注释/图片 quad 经 `OverlayGeom::local` 复用——替代每 quad
            // `pt_to_local` 各自重推 `page_bitmap_size`/`display_height`。**`disp_h` 用
            // `display_height(dim, card_w)`（与 `pt_to_local` 内部同位），不复用 `card_h`
            // （分页 contain-fit 封顶下 `card_h ≠ display_height`，强并即几何漂移，K153）。
            let overlay_geom = OverlayGeom::new(dim, card_w, scale, bmp);

            // 收集该页在**当前密度**下已就绪的瓦片（Arc 克隆 + 卡片局部定位）。
            let slot = &self.slots[i];
            let tile_ok = (slot.tile_scale - scale).abs() <= 1e-4;
            // 可见矩形（卡局部显示 px）——下方「整组就位」原子换判定用（D4 覆盖判定与
            // 2026-12-07 马赛克/带机制已整体退役，见 `page_base_chain` 注）。
            let visible_rect = self.page_visible_rect(i, scroll_y, viewport_h, page_width, wrap_w);
            // 底图选择提前（D3 簇 2 单源 `page_base_chain`，本帧「同帧不混叠」门控的输入之一）：
            // 当前密度封面 → 旧密度封面拉伸兜底（prev_cover / 低档在位封面）→ 空闲预取走廊
            // 封面 → 中清 → 缩略图。缩放期不闪白（宁可瞬时模糊也要有底图）；全空（首开/极速
            // 拖动 / 真正初始加载）才落「加载中」占位。
            // **2026-12-07 Option-1（稳定整页图过渡）**：缩放显示路径整体退役 zoom_base 带
            // 机制，armed 期即显示本单张链整页图（随缩放拉伸、绝不逐帧换源/绝不画瓦片带）——
            // S5 回收 `zoom_armed` 早退 + `relocate_stale_zoomed_covers` 桥保证 armed 全弧链
            // 非空；判定在 `page_base_chain` 单源内，与 switch_body_base 同源（K153）。
            let pbs = super::page_base_chain(slot, scale, card_w, dim, scale_factor);
            let base = pbs.base;
            // 「有底」判定 = 单张底图在位（Option-1：band 恒空、无其它底来源）——作为
            // 「宁糊不混」门控输入与「加载中」占位判断；缺底（真正初始加载）才落加载占位。
            let has_base = base.is_some();
            let mut tiles: Vec<(f32, f32, f32, f32, Arc<RenderImage>)> = Vec::new();
            let mut group_complete = false;
            if tile_ok && !slot.tiles.is_empty() {
                tiles.reserve(slot.tiles.len());
                for ts in slot.tiles.values() {
                    // 统一瓦片设备网格（交叉线根治）：同一页卡内所有瓦片共用同一设备网格
                    // → 相邻片有效缩放比恒等（K201 判别 a）。
                    let (lx, ly, rx, ry) = super::tile_device_rect(
                        ts.x0,
                        ts.y0,
                        ts.w,
                        ts.h,
                        bmp,
                        card_w,
                        card_h,
                        scale_factor,
                        TILE_SIZE,
                    );
                    tiles.push((lx, ly, rx - lx, ry - ly, ts.image.clone()));
                }
                // 新密度瓦片「整组就位」判定（R2 原子换）：与瓦片调度同源几何
                // （`page_visible_rect` + `visible_tile_range`，含 TILE_MARGIN：调度侧只派
                // 可见矩形 + margin 的格子 → 组 = 该集合，不是整页 rows×cols——高倍/大页的
                // 页高远超视口，整页组永远不会到齐，会永久停在糊底）。与
                // `retire_high_scale_covers` 的「可见区铺满」对账同一套数学。
                group_complete = visible_rect
                    .and_then(|rect| {
                        crate::pdf::layout::visible_tile_range_axis(
                            bmp,
                            card_w,
                            disp_h,
                            rect,
                            TILE_SIZE,
                            TILE_MARGIN,
                            config::pdf::TILE_MARGIN_COL,
                        )
                    })
                    .is_some_and(|(r0, c0, r1, c1)| {
                        crate::pdf::layout::tile_range_all_in_slot(&slot.tiles, r0, c0, r1, c1)
                    });
            }
            // **S 系列双密度混叠根治门控**：底图链为非当前密度（`cover_now` 缺席 →
            // prev_cover/prefetch/mid/thumb 其一在供）且瓦片只**部分**到达 → 本帧不绘制任何
            // 新密度瓦片，整页统一显示旧底（宁糊不混）；新密度对「已有旧底」的页整组一次换。
            // 仅「当前密度封面在位」或「全无底图（全新页，无旧底可混 → 保持流式）」例外。
            let render_tiles = tile_ok
                && !tiles.is_empty()
                && tiles_layer_allowed(pbs.cover_now, has_base, group_complete);
            if render_tiles {
                // 观测探针：本帧实际挂入卡片 DOM 的瓦片 img 元素数（S-series 原子换回归断言，
                // 区分「旧底图 img」与「新瓦片 img」：修复前部分瓦片即 element 落树）。
                // pass 级累加（见函数首清零），多页窗 = 各页之和。
                self.obs
                    .last_frame_tiles_drawn
                    .set(self.obs.last_frame_tiles_drawn.get() + tiles.len());
            }
            let mut overlays = selection_overlays_for_page(
                i,
                selection,
                &overlay_geom,
                self.text_pages.get(&i),
                sel_color,
            );
            if searching {
                overlays.extend(search_overlays_for_page(
                    i,
                    &self.search_matches,
                    self.search_active,
                    self.text_pages.get(&i),
                    &overlay_geom,
                    hit_color,
                    active_color,
                ));
            }
            // 待保存注释叠加层（P1：内存叠加渲染，零重载零闪烁；坐标与选区同源）
            overlays.extend(pending_annot_overlays_for_page(
                i,
                &self.pending_annots,
                &overlay_geom,
            ));
            // 灰框（点击命中的待存注释包围盒）
            if let Some(frame) = annot_focus_frame_overlay_for_page(
                i,
                self.focused_annot,
                &self.pending_annots,
                &overlay_geom,
            ) {
                overlays.push(frame);
            }
            // 图片选中描框（左键/右键命中图片 → 青绿色描边；页图片盒未缓存则该帧暂缺）
            if let Some(frame) = image_select_frame_overlay_for_page(
                i,
                self.selected_image,
                self.image_pages.get(&i),
                &overlay_geom,
                img_color,
            ) {
                overlays.push(frame);
            }
            // 卡片保持 **absolute 定位**（页列虚拟化的根基）。⚠️ 不可改成
            // `.relative()`：`absolute`/`relative` 同是 position 设置器、后调用者胜，
            // 一旦覆盖成 relative，页列绝对定位整体失效 → 页距被拉远、滚动跳页、
            // 滚动条量程错乱。选区高亮需要"定位祖先"做锚点 → 改在**卡片内部**包一层
            // `size_full().relative()` 容器：它不影响卡片自身盒定位，又给绝对定位
            // 的子元素提供以卡片左上角为原点的坐标系。
            // T4 GPU 重着色通道：门控开启 + 设了重着色时，显示位图统一携带重着色参数
            // （`img().recolor(...)` → GPU 片元在绘制时着色；worker 已直传未着色原图）。
            let gpu_params = if self.gpu_recolor {
                if let Some(rc) = self.recolor {
                    // 真机诊断 3/4：首个带 recolor 的 img 挂参打一次（门控开启时；latch）。
                    crate::recolor::diag_view_recolor(rc.bg, rc.ink);
                    Some(crate::recolor::to_image_recolor(rc))
                } else {
                    None
                }
            } else {
                None
            };
            let mut card = div()
                .id(SharedString::from(format!("pdf-page-{i}")))
                .debug_selector(move || format!("pdf-page-{i}"))
                .absolute()
                .top(px(top))
                .left(px(snap_left))
                .flex_shrink_0()
                .w(px(card_w_snap))
                .h(px(card_h_snap))
                .rounded(px(4.))
                .border_1()
                .border_color(page_border)
                .overflow_hidden();

            // 三层合成：底图（当前密度封面 → 旧密度封面拉伸兜底 → 空闲预取走廊封面 →
            // 中清 → 缩略图，缩放期不闪白：宁可瞬时模糊也要有底图）→ 瓦片（逐片绝对定位，
            // opaque 覆盖底图）→ 选区/检索高亮。全空（首开/极速拖动）才落「加载中」占位。
            // 瓦片分支受上方 `render_tiles` 门控：旧底 + 部分瓦片 → 走「底图铺满」分支，
            // 本帧不含任何瓦片元素（宁糊不混）。
            let inner: gpui::AnyElement = if render_tiles {
                // 新密度瓦片层：不透明底（base 单张链 → 无底页直接铺瓦片，R3 流式语义）→ 瓦片
                // （逐片**统一设备网格**定位，交叉线根治）。
                let mut c = div().size_full().relative();
                if let Some(base) = base {
                    c = c.child(
                        img(ImageSource::Render(base.clone()))
                            .w(px(card_w_snap))
                            .h(px(card_h_snap))
                            .recolor(gpu_params),
                    );
                }
                for (x, y, w, h, tile_img) in tiles {
                    c = c.child(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .w(px(w))
                            .h(px(h))
                            .child(
                                img(ImageSource::Render(tile_img))
                                    .size_full()
                                    .recolor(gpu_params),
                            ),
                    );
                }
                c.into_any_element()
            } else if let Some(base) = base {
                // 瓦片尚未就绪（快速拖动/首帧过渡/缩放 armed 期）：**单张不透明整页底图**
                // （cover → prev_cover/cover_stale → prefetch → mid → thumb 链，随缩放拉伸）
                // 铺满——宁糊不闪白、不露画布（Option-1：不画瓦片带、不逐帧换源）。
                div()
                    .size_full()
                    .relative()
                    .child(
                        img(ImageSource::Render(base))
                            .w(px(card_w_snap))
                            .h(px(card_h_snap))
                            .recolor(gpu_params),
                    )
                    .into_any_element()
            } else {
                // F4 观测：此处是「第 N 页 加载中…」唯一来源（底图链 cover→prev_cover→
                // 廊封面→mid→thumb 全空）。自增计数器供回归断言「常态主路径不再让可见页
                // 长时间落加载态」（仅剩 worker 未回的第一帧可短暂命中）。
                self.obs
                    .loading_placeholder_hits
                    .set(self.obs.loading_placeholder_hits.get() + 1);
                // D2 渲染层观测：记录本帧占位实际使用的底色（= `placeholder_paper_bg`，
                // 随重着色），供「占位随重着色」连线红测（K153 防镜像 getter 假绿）。
                self.obs
                    .last_placeholder_paper
                    .set(Some(placeholder_paper_bg(self.recolor)));
                div()
                    .size_full()
                    .relative()
                    // 2026-12-01 用户反馈 1（本线）：单列/Facing 滚动新进页占位 = 重着色后纸色
                    // （与就绪内容零亮度跳变、深档不再白块「闪」）+ **无文字**（Folio 纯纸）。
                    // 撤重着色跳变 → 判定测试红（D2 判别）。
                    .child(placeholder_bg_element(placeholder_paper_bg(self.recolor)))
                    .into_any_element()
            };
            // 外挂定位祖先：给选区/检索高亮提供以卡片左上角为原点的坐标系。
            card = card.child(div().size_full().relative().child(inner).children(overlays));
            cards.push(card.into_any_element());
        }
        cards
    }

    /// 已加载正文：**页列 DOM 虚拟化**——scroll 容器里放一个「全文档总高」的定位容器，
    /// 只把可见页 ± MARGIN 的卡片以绝对定位铺进去（`build_visible_page_cards`）。
    /// 整列高度 = total_height，滚动条范围从一开始就正确；远页不参与本帧 DOM/布局。
    pub(super) fn render_pdf_pages(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        page_width: f32,
        page_bg: Hsla,
        page_border: Hsla,
    ) -> gpui::AnyElement {
        let scroll_y = f32::from(-self.scroll.offset().y);
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let (start, end) = keep_window(
            &self.dims,
            &self.page_tops,
            page_width,
            scroll_y,
            viewport_h,
        );
        // 预取可见窗口文本层（低优先级懒加载）：交互时命中测试/复制/高亮已就绪。
        // 快速拖动时**跳过**——正在飞掠的页文本提取纯属浪费；停止后恢复预取。
        if !self.prev_fast {
            self.prefetch_texts(start, end);
            // 图片盒同理（点击/右键命中图片用）：与文本层同节奏懒加载预取。
            self.prefetch_images(start, end);
        }
        let total = self.total_height;
        // P2 选区：render 帧内稳定的快照（高亮渲染用）
        let selection = self.selection();
        let sel_color = selection_color(cx);
        // P3 检索：命中高亮色 + 是否正在检索（非空查询才叠加命中高亮）
        let hit_color = search_hit_color(cx);
        let active_color = search_active_color();
        let searching = !self.search_query.trim().is_empty();
        // 图片选中描框色（青绿系，与选区蓝/检索/灰框均可区分）
        let img_color = image_select_frame_color(cx);
        let scale_factor = window.scale_factor();

        // **body 恒渲染（Folio 忠实重构 2026-11-30）**：页卡**永不抑制**——下层最终布局照常
        // 物化渲染（其 base/瓦片由常态调度持续预取 = Folio sync 前移，切换覆盖层揭示时已
        // 就绪），单影语义由**不透明覆盖层**（切换轻过渡 `#pdf-switch-overlay` inset_0 全盖 +
        // 画布底 + 快照页图）保证。几何/调度照常；`#pdf-pages` 容器高度/滚动条量程不变。
        // 事件仍经滚动容器照常冒泡（覆盖层零监听透传）。
        let cards: Vec<gpui::AnyElement> = self.build_visible_page_cards(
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
            None, // 连续页列：不用分页布局定位
        );

        // 非溢出档鼠标缩放水平偏移：行 justify_center 居中的是「外边距盒」→ 在内容上加
        // 不对称外边距 `ml=2·max(off,0)` / `mr=2·max(−off,0)` 即把内容列平移 `off`
        // （演算 K177：`内容左 = (wrap−页宽−ml−mr)/2 + ml = (wrap−页宽)/2 + off`，与命中链
        // `column_left + x_zoom_offset` 逐值同源；taffy 0.13 `used_space` 含 margin，
        // justify_center 按外边距盒居中）。off=0 时的 ml=mr=0 → 与旧 justify_center 逐字节一致。
        let x_off = self.x_zoom_offset;
        let ml = (2.0 * x_off).max(0.0);
        let mr = (2.0 * -x_off).max(0.0);
        let content = div()
            .id("pdf-pages")
            .debug_selector(|| "pdf-pages".into())
            .relative()
            .w(px(page_width))
            .h(px(total))
            .ml(px(ml))
            .mr(px(mr))
            .children(cards);

        // 横向+竖向滚动容器 + 定位页列（水平居中，宽 = 页宽，高 = 全文档总高）
        // wrap 不写死宽度：`w_full` 铺满滚动容器可视区 → 内容 justify_center 即
        // 真正居中（不再依赖 window.bounds / scroll.bounds，首帧与每次布局都正确，
        // 侧边栏/分屏等使可视区窄于窗口的形态也不会右偏）；
        // `min_w(页宽+边距)` 保证可视区更窄时 wrap 宽于视口 → 触发横向滚动条，
        // 可滚到全部页面不被左边裁剪。
        div()
            .id("pdf-scroll")
            .debug_selector(|| "pdf-scroll".into())
            .size_full()
            .overflow_y_scroll()
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            // P2 文本层交互：点选聚焦 → 拖拽选区 → Ctrl/Cmd+C 复制（坐标链见 hit_test）
            .track_focus(&self.focus_handle)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                div()
                    .id("pdf-column-wrap")
                    .w_full()
                    .min_w(px(page_width + 2.0 * PAGE_PAD_X))
                    .flex()
                    .flex_row()
                    .justify_center()
                    // Ctrl+滚轮缩放：挂在 wrap（pdf-scroll 的子树）上，bubble 期先于
                    // pdf-scroll 的内置滚动处理 → Ctrl 时 stop_propagation 可阻止滚动；
                    // 普通滚轮不拦截，仍回落到滚动容器。覆盖整个可视区（含页边距）。
                    .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
                    .child(content),
            )
            .into_any_element()
    }
}
