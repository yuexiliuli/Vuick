//! PDF 阅读器子模块：单列连续页列（页卡构建 + 页列 DOM 虚拟化滚动容器）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；`build_visible_page_cards` /
//! `render_pdf_pages` 被 paged 子模块与 mod 入口调用，升 `pub(super)`。

use super::super::*;
use super::overlays::*;
use super::{page_base_image, tiles_layer_allowed};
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
            // 瓦片按显示密度 1:1 渲染；这里算出位图→CSS 的分轴缩放，放置瓦片与
            // 文本高亮（`pt_to_local` 同源）逐像素对齐。分页卡按自身宽高（`card_w/h`）
            // 缩放——连续时 card_w==page_width、card_h==disp_h，行为不变。
            let scale = render_scale(card_w, scale_factor, dim.0);
            let bmp = page_bitmap_size(dim, scale);
            let (sx, sy) = bitmap_display_scales(bmp, card_w, card_h);

            // 收集该页在**当前密度**下已就绪的瓦片（Arc 克隆 + 卡片局部定位）。
            let slot = &self.slots[i];
            let tile_ok = (slot.tile_scale - scale).abs() <= 1e-4;
            let slot_thumb = slot.thumb.clone();
            let slot_mid = slot.mid.clone();
            // 首屏整页锐化封面（满显示密度；缩放过期时 schedule_tiles 已移入 prev_cover）。
            // **D1 渲染门同源**：`cover_now` 判定与派发侧同用 `cover_serves_scale`——高倍
            // （render_scale > COVER_DENSITY_EPS_ZOOM）下 cap 截断的 4.0 糊封面**不得**再当
            // `cover_now`（否则 tiles_layer_allowed 豁免宁糊不混组闸 → 锐瓦片盖糊底 =
            // 「糊→闪→清晰」）；cap 邻域「cover_serves_scale」刃语义与低倍等值判定逐值一致。
            let slot_cover = if super::cover_serves_current_density(slot.cover_scale, scale) {
                slot.cover.clone()
            } else {
                None
            };
            // 缩放过渡期兜底：旧密度封面（schedule_tiles 从 cover 移入）在新密度封面到位前
            // 按新页宽 CSS 拉伸铺满，防「Ctrl+滚轮缩放期间每档闪一次『加载中』」空白。
            let slot_prev_cover = slot.prev_cover.clone();
            // **P1 ③（邻居降档封面入视防闪白）**：邻居页封面降到 ~2.0 档后，入视首帧若恰逢
            // VeryFast（纯平移不跑 schedule 迁移 stale→prev_cover），该 2.0 封面仍在 slot.cover、
            // 密度 ≠ 当前 cscale → `slot_cover` 缺席 → 无底图 → 闪「加载中」。把「密度不符但在位
            // 的低档封面」也纳入过渡底图链（与 prev_cover 同角色、CSS 拉伸铺满）；schedule 随后
            // 迁移 + 满密重派，或满密封面到位即替换——过渡期屏显恒有底图。
            let slot_cover_stale = if slot_cover.is_some() || slot.cover_scale.abs() <= 1e-4 {
                None
            } else {
                slot.cover.clone()
            };
            // F4 空闲预取走廊封面（0.5 密度整页）：高速平移切入的新页在满密度封面/瓦片
            // 就位前的即时底图（瓦片未到、封面在途时 CSS 拉伸铺满，优于「加载中」白块）。
            // **S2 修正（评审 BLOCK①）**：仅当**当前 cscale 密度** cover 在位才隐藏 preview；
            // stale cover（`cover_scale≠当前 cscale`，缩放中途旧档）在位时 preview 仍作底图，
            // 屏显从「旧封面复利拉伸」降为「当前档 0.5 密度」——与 `collect_prefetch_cover_results`
            // 的「仅当前密度 cover 才弃」对称，共同让原地连续多档缩放的可见页能吃到 preview。
            let slot_prefetch = slot.prefetch_cover.clone().filter(|_| {
                slot.cover.is_none()
                    || (slot.cover_scale - cover_scale(dim, card_w, scale_factor)).abs() > 1e-4
            });
            // 底图选择提前（本帧「同帧不混叠」门控的输入之一）：当前密度封面 → 旧密度封面
            // 拉伸兜底（prev_cover 平移过渡桥 / P1 ③ 低档在位封面）→ 空闲预取走廊封面 → 中清
            // → 缩略图。缩放期不闪白（宁可瞬时模糊也要有底图）；全空（首开/极速拖动）才落
            // 「加载中」占位。
            // **D2 高倍过渡活基**：armed 首帧把上一档真密度瓦片挪进 `zoom_base`（见
            // `harvest_zoom_base`），过渡期屏显底 = 该**无缝马赛克**（密度 = 上一档 render_scale，
            // 可持续到渲染上限）——比 cap 4.0 的 cover_stale 更锐 → 消除「先糊→整组原子换」的
            // 「先糊」段。底优先级 = cover_now（当前密度封面，最锐）→ **zoom_base（上一档真
            // 密度马赛克）** → cover_stale（4.0 拉伸）→ prefetch → mid → thumb。zoom_base 是
            // 多片马赛克、非单张位图，须单独铺（`zoom_base_element`），故 zoom_base 活跃时
            // 不再让 page_base_image 选择 cover_stale/prefetch/mid/thumb（其各档都 ≤4.0 密度）。
            let cover_stale = slot_prev_cover.as_ref().or(slot_cover_stale.as_ref());
            let zoom_base_active = !slot.zoom_base.is_empty();
            let base = if zoom_base_active && slot_cover.is_none() {
                None // zoom_base 马赛克接管（优先级高于 cover_stale/prefetch/mid/thumb）
            } else {
                page_base_image(
                    slot_cover.as_ref(),
                    cover_stale,
                    slot_prefetch.as_ref(),
                    slot_mid.as_ref(),
                    slot_thumb.as_ref(),
                )
            };
            // 「有底」判定含 zoom_base 马赛克（宁糊不混门控输入 / 「加载中」占位判断）——
            // zoom_base 在供时该页视为「已有旧底」（即便无单张底图），部分新瓦片不得混上屏。
            let has_base = base.is_some() || zoom_base_active;
            let mut tiles: Vec<(f32, f32, f32, f32, Arc<RenderImage>)> = Vec::new();
            let mut group_complete = false;
            if tile_ok && !slot.tiles.is_empty() {
                tiles.reserve(slot.tiles.len());
                for ts in slot.tiles.values() {
                    tiles.push((
                        ts.x0 as f32 * sx,
                        ts.y0 as f32 * sy,
                        ts.w as f32 * sx,
                        ts.h as f32 * sy,
                        ts.image.clone(),
                    ));
                }
                // 新密度瓦片「整组就位」判定（R2 原子换）：与瓦片调度同源几何
                // （`page_visible_rect` + `visible_tile_range`，含 TILE_MARGIN：调度侧只派
                // 可见矩形 + margin 的格子 → 组 = 该集合，不是整页 rows×cols——高倍/大页的
                // 页高远超视口，整页组永远不会到齐，会永久停在糊底）。与
                // `retire_high_scale_covers` 的「可见区铺满」对账同一套数学。
                group_complete = self
                    .page_visible_rect(i, scroll_y, viewport_h, page_width, wrap_w)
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
                && tiles_layer_allowed(slot_cover.is_some(), has_base, group_complete);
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
                dim,
                card_w, // 显示宽 = 卡宽（分页 = cell_rect.w×zoom；连续 = page_width，不变）
                scale,
                self.text_pages.get(&i),
                sel_color,
            );
            if searching {
                overlays.extend(search_overlays_for_page(
                    i,
                    &self.search_matches,
                    self.search_active,
                    self.text_pages.get(&i),
                    dim,
                    card_w,
                    scale,
                    hit_color,
                    active_color,
                ));
            }
            // 待保存注释叠加层（P1：内存叠加渲染，零重载零闪烁；坐标与选区同源）
            overlays.extend(pending_annot_overlays_for_page(
                i,
                &self.pending_annots,
                dim,
                card_w,
                scale,
            ));
            // 灰框（点击命中的待存注释包围盒）
            if let Some(frame) = annot_focus_frame_overlay_for_page(
                i,
                self.focused_annot,
                &self.pending_annots,
                dim,
                card_w,
                scale,
            ) {
                overlays.push(frame);
            }
            // 图片选中描框（左键/右键命中图片 → 青绿色描边；页图片盒未缓存则该帧暂缺）
            if let Some(frame) = image_select_frame_overlay_for_page(
                i,
                self.selected_image,
                self.image_pages.get(&i),
                dim,
                card_w,
                scale,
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
            } else if has_base {
                // 瓦片尚未就绪：占位底图铺满（快速拖动/首帧过渡）——单张底图（封面/桥/预览/
                // 中清/缩略）或 **D2 高倍过渡活基**（`zoom_base` 无缝马赛克，见
                // `zoom_base_element`；只有 zoom_base 活跃且无单张底图时走马赛克分支）。
                div()
                    .size_full()
                    .relative()
                    .child(if let Some(base) = base {
                        img(ImageSource::Render(base))
                            .w(px(card_w_snap))
                            .h(px(card_h_snap))
                            .recolor(gpu_params)
                            .into_any_element()
                    } else {
                        // has_base && base=None ⇒ zoom_base 活跃且非空（见上方 base 计算），
                        // 一定可取到马赛克元素。
                        self.zoom_base_element(i, card_w, disp_h, gpu_params)
                            .expect("has_base 且无单张底图 ⇒ zoom_base 非空")
                            .into_any_element()
                    })
                    .into_any_element()
            } else {
                // F4 观测：此处是「第 N 页 加载中…」唯一来源（底图链 cover→prev_cover→
                // 廊封面→mid→thumb 全空）。自增计数器供回归断言「常态主路径不再让可见页
                // 长时间落加载态」（仅剩 worker 未回的第一帧可短暂命中）。
                self.obs
                    .loading_placeholder_hits
                    .set(self.obs.loading_placeholder_hits.get() + 1);
                div()
                    .size_full()
                    .relative()
                    // 2026-12-01 用户反馈 1：页未加载占位改**纸白底**（PDF 内容本体恒白，白占位
                    // 与内容过渡零跳变；深/亮主题一律白，暗主题不再黑底）。文字用固定中灰
                    // （白底上 `page_border` 亮档过浅不可读）。
                    .bg(ui::content_colors::PDF_PAPER_BG_LIGHT)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(ui::content_colors::PDF_PLACEHOLDER_TEXT)
                            .child(format!("第 {} 页 加载中…", i + 1)),
                    )
                    .into_any_element()
            };
            // 外挂定位祖先：给选区/检索高亮提供以卡片左上角为原点的坐标系。
            card = card.child(div().size_full().relative().child(inner).children(overlays));
            cards.push(card.into_any_element());
        }
        cards
    }

    /// **D2 高倍缩放过渡活基马赛克元素**：把 `slot.zoom_base`（上一档真密度已渲染瓦片）按
    /// `zoom_base_scale` 位图密度分轴缩放、**逐片绝对定位拼接成无缝马赛克**——每片起始 =
    /// `TileSlot::x0/y0`（页位图绝对坐标 = col/row×TILE_SIZE，同一密度），相邻 tile 接缝
    /// 对齐（禁 bleed），作该页 base 图层（比被 [`config::pdf::COVER_SCALE_CAP`] 截断的 4.0
    /// 糊封面拉伸更锐）。zoom_base 空 → `None`。放置/缩放与常态瓦片同源数学（同一
    /// `bitmap_display_scales` 姿势，`card_w/card_h` 用未量化真值——P3 密度几何口径）。
    fn zoom_base_element(
        &self,
        page: usize,
        card_w: f32,
        card_h: f32,
        gpu_params: Option<gpui::ImageRecolor>,
    ) -> Option<gpui::AnyElement> {
        let slot = &self.slots[page];
        if slot.zoom_base.is_empty() {
            return None;
        }
        let dim = self.dims[page];
        let scale_old = slot.zoom_base_scale.max(1e-4);
        let bmp_old = page_bitmap_size(dim, scale_old);
        let (sx_old, sy_old) = bitmap_display_scales(bmp_old, card_w, card_h);
        let mut c = div().size_full().relative();
        for ts in &slot.zoom_base {
            c = c.child(
                div()
                    .absolute()
                    .left(px(ts.x0 as f32 * sx_old))
                    .top(px(ts.y0 as f32 * sy_old))
                    .w(px(ts.w as f32 * sx_old))
                    .h(px(ts.h as f32 * sy_old))
                    .child(
                        img(ImageSource::Render(ts.image.clone()))
                            .size_full()
                            .recolor(gpu_params),
                    ),
            );
        }
        Some(c.into_any_element())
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

        // **body 恒渲染（Folio 忠实重构 2026-11-30）**：morph 活跃期**不再抑制**页卡——下层
        // 最终布局照常物化渲染（其 base/瓦片由常态调度持续预取 = Folio sync 前移，揭示时已
        // 就绪），单影语义由**不透明遮罩**（`#pdf-morph` inset_0 全盖 + 不透明白底 + 飞行页图）
        // 保证。几何/调度照常（to_rects/resolve/seal 不依赖卡 DOM）；`#pdf-pages` 容器高度/
        // 滚动条量程不变。事件仍经滚动容器冒泡触发取消（overlay 零监听透传）。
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
