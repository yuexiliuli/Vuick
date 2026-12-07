//! PDF 阅读器子模块：上屏渲染入口（原 `view/render.rs` 拆出，K205 纯搬移）。
//!
//! 覆盖 [`gpui::Render`] 全链路：状态路由（错误 / 加载中 / 已加载）、外层画布与滚动条、
//! **页列 DOM 虚拟化**（[`continuous`] 的 `build_visible_page_cards` → 只铺「可见页 ± MARGIN」
//! 的绝对定位卡片，长文档换帧 O(可见页)）、三层合成（底图封面/中清/缩略 → 瓦片 → 选区/检索
//! 高亮）。子模块按职责拆到 `render/` 下：
//! - [`continuous`]：单列连续页列（页卡构建 + 虚拟化滚动容器）；
//! - [`paged`]：分页页排（`cell_rect`×zoom 绝对定位，双页 2-up）；
//! - [`grid`]：网格总览（卡区虚拟化 + 拖拽重组覆盖层）；
//! - [`toolbar`]：网格顶栏（全选/清空/退出 + 删除·拆分·提取·合并·旋转）；
//! - [`overlays`]：选区 / 检索命中 / 待存注释 / 图片选中描框的纯几何叠加函数与配色；
//! - [`sel_card`]：选中文字后的操作菜单浮层（deferred 锚定）。
//! 本模块保留 [`Render::render`] 入口、根布局、错误/加载占位与两个跨子模块共享的纯函数
//! （[`page_base_image`] / [`tiles_layer_allowed`]）。

// 页渲染内核逐参数传参 → 放行
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

use super::*;
use gpui::StyledImage as _;
use gpui::prelude::FluentBuilder as _;

mod continuous;
mod grid;
mod overlays;
mod paged;
mod sel_card;
mod toolbar;

/// 三层合成中「新密度瓦片层是否允许上屏」的纯判定（S 系列双密度混叠根治，R1/R2/R3）。
///
/// 用户反馈放大缩小 PDF「似乎有东西盖在 PDF 上」、代码区缩放中「块状抖动」：settle 收口期
/// 新密度瓦片**逐块异步到位**、盖在「旧档封面被 CSS 拉伸」的底图上 → 同一页出现
/// `锐瓦片区 vs 糊底区` 的**扁平密度差**块状混叠。本判定是「同帧不混叠」不变式的唯一
/// 门控点，三条件任一满足才允许把瓦片层叠上屏：
/// - **`cover_now`（当前密度整页封面）在位** → 允许：底图与瓦片同密度，无密度差可混叠
///   （cap 邻域 `cover_serves_scale` 语义已把 4.0 封面视作等效当前密度，沿袭既有判定）；
/// - **全无底图**（`base == false`）→ 允许：首开/高速平移切入的**从未显示过**的新页没有
///   任何旧/低密度底可混 → 保持既有逐片流式出片（R3，不得误伤）；
/// - **瓦片整组就位**（`group_complete`，可见矩形 + `TILE_MARGIN` 每格都在槽，见
///   [`crate::pdf::layout::tile_range_all_in_slot`]）→ 允许：新密度内容对「已有旧底」的页
///   **整页一次换**（旧状 → 整页 sharp 一次跳变，R2 原子换）。
///
/// 三者全不满足（底图为旧/低密度 `prev_cover`/`prefetch`/`mid`/`thumb`，瓦片只部分到达）→
/// **禁止**绘制任何部分瓦片：整页统一显示旧底拉伸（**宁糊不混**），块状混叠从根上杜绝。
pub(crate) fn tiles_layer_allowed(cover_now: bool, base: bool, group_complete: bool) -> bool {
    cover_now || !base || group_complete
}

/// 封面位图密度是否**服务于当前显示密度**（D1「渲染门同源」唯一判定点）：直通
/// [`crate::pdf::layout::cover_serves_scale`]（cap 刀刃稳健化的唯一纯函数），与瓦片派发侧
/// （`tiles/schedule.rs` `plan_tiles_in_window` 的 `cover_serves_tile_density`）**同一判据**。
///
/// 用意：渲染门 `cover_now`（`slot_cover` / 切换覆盖层底图门）必须与派发侧对同一截断封面的
/// 密度结论**同相**——高倍（`render_scale > COVER_DENSITY_EPS_ZOOM`）下 cap 截断的 4.0
/// 糊封面**不得再被当 cover_now**，否则 `tiles_layer_allowed` 的「cover_now → 同密度 →
/// 允许部分瓦片上屏」豁免失效 → 新密度锐瓦片逐帧涌出盖在糊底上 = 每步缩放「糊（cap 底
/// 拉伸）→ 闪（锐瓦片密度跳变）→ 清晰」；改用本函数后 cap 糊封面被按旧底对待（宁糊不混
/// 组闸生效），只有整组瓦片到位才**整组原子换**。
///
/// 切换覆盖层底图门（`view/switch.rs` `switch_body_base`）与 continuous.rs `slot_cover`
/// 全部走本函数，防 K153 两路分叉。低倍（`coverscale==scale`）与 cap 刀刃区（`(4.0, 4.06]`）
/// 行为与既有 `cover_scale` 等值判定逐值一致。
#[inline]
pub(crate) fn cover_serves_current_density(slot_cover_scale: f32, scale: f32) -> bool {
    crate::pdf::layout::cover_serves_scale(slot_cover_scale, scale)
}

/// 0.5 置中**向零**取整（镜像 gpui `round_to_device_pixel`/`round_half_toward_zero`，
/// vendor `util.rs:140/130`——`pub(crate)` 不可跨 crate 引用）。交叉线修复的网格边界
/// 必须与 gpui `snap_bounds`（window.rs:3308-3318）**逐位同数学**，缺 `copysign`/向零舍
/// 都会在 X.5 处差 1 设备 px、破「snap 幂等」前提。
#[inline]
pub(crate) fn round_half_toward_zero(v: f32) -> f32 {
    (v.abs() - 0.5).ceil().copysign(v)
}

/// **统一瓦片设备网格（2026-12-07 交叉线根治，保留锐度；2026-12-07 评审加固相位有界）**：
/// 把某页某瓦片（源位图 `(x0,y0,w,h)`，含出血、夹页后——与 [`crate::pdf::layout::tile_rect`]
/// 输出同源）的目标显示矩形推导成**同一页卡内所有瓦片共享一套设备网格**上的**已对齐整数设备
/// 边界**，返回逻辑 px `(left, top, right, bottom)`（放置后 gpui 逐片 `snap_bounds` **幂等**）。
///
/// 机制：以页卡内容原点（卡局部 0，容器已由 P3 `snap_to_device_rect` 打到设备网格）为参考，
/// 每 `tile_size` 源像素固定「`round_half_toward_zero(tile_size·sx·sf)` 设备 px」的统一步长
/// （整数），全带共用该步长 → 左边界链式统一（`left_{c+1} − left_c = step` 恰为整数）。
///
/// 由此（内部整格 = 源宽恰为 `tile_size + 2·bleed`、两侧出血完整不夹页）：
/// - **相邻内部瓦片有效设备缩放比恒相等**：设备宽统一取
///   `devw = max(round(step·(T+2·bleed)/T), step + 1)` → 每片 `dev宽/src宽`
///   （= `devw/(T+2·bleed)`）恒等（判别 a）；
/// - **接缝内容相位有界 ≤0.5 设备 px（亚像素，非「归零」）**：宽度第一个式子把
///   `T·(devw/(T+2·bleed))` 钉到 `step ± ½·T/(T+2·bleed)` → 内容相位
///   `|T·scale_eff − step| ≤ ½·T/(T+2·bleed) < 0.5`；
/// - **目标端恒重叠无洞**：相邻内部片 `left` 步进恰 `step` → 重叠 = `devw − step`；
///   对 `step ≥ 65`（本仓关心区间）`round(step·(T+2·bleed)/T) − step = round(step·2·bleed/T)
///   ≥ 1` → 第一式子即保重叠 ≥1；极端低倍（`step < 65`，整页尚且亚像素不可辨）由
///   `max(..., step + 1)` 保底重叠 ≥1。
///   ⚠️ 评审原案 `max(round(step·(T+2·bleed)/T), step + 2·round(bleed·g))` 的第二个式子
///   在 sf=1@500%（step=903）等 worst case 会盖过相位式子（`step+2R=911 > 910`）→ 相位回
///   ≈0.94 设备 px 破 ≤0.5 界；且其声明的「step<64 后者保 ≥1px」实际 `2·round(bleed·g)=0`。
///   **本实现改保底为 `step + 1`**（K122 偏差显式声明）：相位界不破 + 重叠恒 ≥1。
/// - **首/末边缘瓦片（源宽 < 整格，页边界夹页）沿用现逻辑**（`right=round((x0+w)·g)`，
///   夹到页内不越界）：与相邻内部片的临界相位**非 ≤0.5 硬断言覆盖**——实测最坏 ≈0.99
///   设备 px（sf=1.25@510% col0↔col1，处页宽 ~21% 处），**有界（≤1 设备 px）、pre-existing
///   （非本网格修复引入）、仅边缘列**。显式标注为**边界豁免项**（非内部接缝；若真机 >400%
///   高倍仍见 ~1px 细线且定位在边缘列，真机复验点即此处）。
///
/// 返回逻辑 px 供绝对定位；`logical·sf` 恰为上述整数设备边界（除 ULP 抖动），gpui snap
/// 原样落回 → 幂等。常态瓦片放置使用本函数。
pub(crate) fn tile_device_rect(
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    bmp: (u32, u32),
    display_w: f32,
    disp_h: f32,
    scale_factor: f32,
    tile_size: u32,
) -> (f32, f32, f32, f32) {
    let sf = scale_factor.max(0.01);
    let tile_size = tile_size.max(1) as f32;
    let bleed = config::pdf::TILE_BLEED as f32;
    let (sx, sy) = crate::pdf::layout::bitmap_display_scales(bmp, display_w, disp_h);
    // 统一设备步长（整数设备 px / 每 tile_size 源像素）。
    let step_x = round_half_toward_zero(tile_size * sx * sf).max(1.0);
    let step_y = round_half_toward_zero(tile_size * sy * sf).max(1.0);
    let gx = step_x / tile_size;
    let gy = step_y / tile_size;
    // 左/T 边界：链式统一（内部或边缘都在同一网格上，相邻差恰为 step）。
    let left = round_half_toward_zero(x0 as f32 * gx);
    let top = round_half_toward_zero(y0 as f32 * gy);
    // 内部整格宽度（相位有界）+ 首/末边缘夹页现逻辑。
    let full_w = tile_size + 2.0 * bleed;
    let full_h = tile_size + 2.0 * bleed;
    // 相位有界统一设备宽：devw = max(round(step·(T+2b)/T), step + 1)。
    //   - 第一式子：|T·(devw/(T+2b)) − step| ≤ ½·T/(T+2b) < 0.5（内容相位有界）；
    //   - 第二式子 step+1：极端低倍（step<~65、整页亚像素不可辨）保底重叠 ≥1（无洞）——
    //     其余区间第一式子本身即给出重叠 round(step·2b/T) ≥ 1，floor 不参与。
    //   （复盘：评审原案 floor 用 step+2·round(bleed·g) 会在 sf=1@500% 等盖过相位式子破界，
    //     且低倍时 2·round(bleed·g)=0 不保底——改 step+1。）
    let devw = |step: f32, full: f32| -> f32 {
        let phase_w = round_half_toward_zero(step * full / tile_size);
        phase_w.max(step + 1.0)
    };
    let right = if (w as f32 - full_w).abs() <= 0.01 {
        left + devw(step_x, full_w)
    } else {
        round_half_toward_zero((x0 as f32 + w as f32) * gx)
    };
    let bottom = if (h as f32 - full_h).abs() <= 0.01 {
        top + devw(step_y, full_h)
    } else {
        round_half_toward_zero((y0 as f32 + h as f32) * gy)
    };
    (left / sf, top / sf, right / sf, bottom / sf)
}

/// 页卡底图选择（缩放期/方向翻位防闪的纯逻辑，见 [`PdfViewer::build_visible_page_cards`]）：
/// 返回本帧应铺满整页的位图，优先级 **当前密度封面（锐利）→ 过渡底图
/// （[`Slot::prev_cover`]：旧密度封面缩放过渡 CSS 拉伸兜底，或 F2 方向翻位退位封面桥）
/// → 空闲预取走廊封面（[`Slot::prefetch_cover`]：0.5 密度、高速平移切入的即时底图）
/// → 中清 → 缩略**；全空 → `None`（调用方显示「第 N 页 加载中…」——仅首开/极速拖动这类
/// 真的没有任何位图的页才出现）。缩放瞬间 `cover_now` 为 `None`，但只要过渡图还在，底图
/// 就是它而非占位——「宁可瞬时模糊也不闪白」。抽成纯函数便于单测钉死该优先级。
pub(crate) fn page_base_image(
    cover_now: Option<&Arc<RenderImage>>,
    cover_stale: Option<&Arc<RenderImage>>,
    prefetch: Option<&Arc<RenderImage>>,
    mid: Option<&Arc<RenderImage>>,
    thumb: Option<&Arc<RenderImage>>,
) -> Option<Arc<RenderImage>> {
    cover_now
        .or(cover_stale)
        .or(prefetch)
        .or(mid)
        .or(thumb)
        .cloned()
}

/// [`page_base_chain`] 的选择结果（continuous 与 switch 单源共享，K153）：`base` = 单张
/// 整页底图（cover_now → cover_stale → prefetch → mid → thumb；全空 = None），`cover_now` =
/// 当前密度封面是否在位。2026-12-07 决策（Option-1 稳定整页图过渡）：缩放显示路径整体退役
/// zoom_base 带机制，armed 期即显示既有 base 单张链（随缩放拉伸），`page_base_chain` 不再
/// 感知 `slot.zoom_base`、不再返回马赛克叠层标志。
/// - `base = Some`：普通单张底（连续/切换都直接显示同一 Arc）；
/// - `base = None`：单张链全空（真正初始加载，无 cover/prev/mid/thumb）→ 调用方显示不透明
///   纸色占位 `placeholder_paper_bg`——合法初始态（缩放中不出现：armed 期 S5 回收早退 +
///   `relocate_stale_zoomed_covers` 桥保证 cover/prev_cover 在槽）。
pub(crate) struct PageBaseSel {
    /// 单张整页底图（cover_now → cover_stale → prefetch → mid → thumb；全空 = None）。
    pub base: Option<Arc<RenderImage>>,
    /// 当前密度封面是否在位（`tiles_layer_allowed` 的 cover_now 门）。
    pub cover_now: bool,
}

/// 页卡底图选择**全链**（D3 簇 2 单源）：把 continuous.rs `build_visible_page_cards` 的
/// `slot_cover → prev_cover/cover_stale → prefetch_cover → mid → thumb` 选择收敛到一处——
/// continuous 与 switch_body_base 都调用本函数，防两路各自实现分叉（K153）。
/// **2026-12-07 用户决策 Option-1（稳定整页图过渡）**：缩放显示路径**整体退役 zoom_base 带
/// 机制**，`page_base_chain` 只返回单张整页底（不再感知 `slot.zoom_base`、不再有马赛克恒叠
/// 判定）——armed 期可见页显示 base 链整页图拉伸、settle 由 `clear_zoom_bases_when_group_complete`
/// 残留清扫旧路径遗留（band 恒空零开销）。带机制自带缺陷族（逐批 drain 重灌脉冲/缩小 grows
/// 每帧重画/密度跳变位移/cap-EPS 振荡/马赛克恒叠盖锐封面）随之整体退役。
pub(crate) fn page_base_chain(
    slot: &Slot,
    scale: f32,
    card_w: f32,
    dim: (f32, f32),
    sf: f32,
) -> PageBaseSel {
    // D1 渲染门同源：cover_now 判定与派发侧同用 `cover_serves_scale`（cap 截断糊封面不当
    // 当前密度），continuous 与 switch 共用——K153 防两路分叉。
    let slot_cover = if cover_serves_current_density(slot.cover_scale, scale) {
        slot.cover.clone()
    } else {
        None
    };
    // P1 ③（邻居降档封面入视防闪白）：密度不符但在位的低档封面与 prev_cover 同角色。
    let slot_cover_stale = if slot_cover.is_some() || slot.cover_scale.abs() <= 1e-4 {
        None
    } else {
        slot.cover.clone()
    };
    // F4 走廊预取过滤：仅**当前 cscale 密度** cover 在位才隐藏（与 collect_prefetch_cover_results
    // 的「仅当前密度 cover 才弃」对称，让原地连续多档缩放的可见页能吃到 preview）。
    let slot_prefetch = slot.prefetch_cover.clone().filter(|_| {
        slot.cover.is_none() || (slot.cover_scale - cover_scale(dim, card_w, sf)).abs() > 1e-4
    });
    let cover_stale = slot.prev_cover.as_ref().or(slot_cover_stale.as_ref());
    let cover_now = slot_cover.is_some();
    // 底图选择：当前密度封面 → 旧密度封面拉伸兜底（prev_cover 平移过渡桥 / P1 ③ 低档在位
    // 封面）→ 空闲预取走廊封面 → 中清 → 缩略图。全空 → None（初始加载纸色占位；Option-1 下
    // armed 期由 S5 回收早退 + relocate 桥保证链非空 → 缩放过渡帧无整页空窗）。
    let base = page_base_image(
        slot_cover.as_ref(),
        cover_stale,
        slot_prefetch.as_ref(),
        slot.mid.as_ref(),
        slot.thumb.as_ref(),
    );
    PageBaseSel { base, cover_now }
}

/// 未就绪页占位底色 = **重着色后纸色**（2026-12-01 用户反馈 1）：与就绪内容**零亮度跳变**
/// （占位与重着色画布色同源——深档滚入新页不再白块「闪」）；无重着色 = 白纸
/// （[`ui::content_colors::PDF_PAPER_BG_LIGHT`]，Folio 一致——PDF 内容本体恒白）。
/// darkness 只在 shell_pdf 定一次、pdf 侧原样消费 `RecolorParams.bg`（不镜像 Theme::is_dark，
/// K153 防双判据分叉）；纸色由偏好档直接定（Night=0x202020 / Eye=0xC7EDCC /
/// Parchment=0xFBF0D9 / Custom=用户色）。
pub(crate) fn placeholder_paper_bg(recolor: Option<crate::recolor::RecolorParams>) -> Hsla {
    match recolor {
        Some(p) => ui::content_colors::rgb3_to_hsla(p.bg),
        None => ui::content_colors::PDF_PAPER_BG_LIGHT,
    }
}

/// 未就绪页占位元素：**纯纸色底 + 无任何文字/子元素**（2026-12-01 与 Folio 一致——Folio
/// 空瓦片即纯白纸、无「第 N 页 加载中」）。三处占位（continuous / grid / 切换覆盖层兜底）
/// 共用同一 no-text 构造 = 单一来源，防一处改观感他处忘改（K153）；id / 定位由调用方挂
/// （网格 `pdf-grid-ph-{i}`、切换 `pdf-switch-ph-{page}`）。
pub(crate) fn placeholder_bg_element(paper: Hsla) -> gpui::Div {
    div().size_full().bg(paper)
}

impl Render for PdfViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_window(window, cx);
        let canvas = self.bg.unwrap_or_else(|| Self::default_canvas(cx));
        let (page_bg, page_border) = Self::page_card_colors(cx);
        let page_width = self.page_width();

        // 错误 / 加载中 / 已加载三种状态（已加载再按 grid_mode / page_mode 三路分派：
        // 网格视图 vs 分页页排 vs 单列连续阅读）
        let body: gpui::AnyElement = if let Some(err) = &self.state.load_error {
            Self::pdf_placeholder_body(&format!("无法打开 PDF：{err}"), page_border)
        } else if self.state.loading || self.dims.is_empty() {
            Self::pdf_placeholder_body("正在解析 PDF…", page_border)
        } else if self.grid_mode {
            self.render_pdf_grid(window, cx)
        } else if self.page_mode != PageMode::Continuous {
            self.render_pdf_pages_paged(window, cx, page_width, page_bg, page_border)
        } else {
            self.render_pdf_pages(window, cx, page_width, page_bg, page_border)
        };
        // Phase B1：选中弹卡（独立 deferred 浮层，随滚动/重选/点外/Esc 关闭）。
        let sel_overlay = self.sel_card_element(window, cx);
        // 模式切换轻过渡覆盖层（B1, 2026-12-01）：非网格真实翻转时叠加「内容恒为图」的
        // 静态快照覆盖层（读侧 page_base_image 链，宁糊不白）；目标带就绪 / `SWITCH_HOLD_MS`
        // cap 到点后整层摘除（body 恒渲染，单影语义 = 本覆盖层的不透明画布底保证）。
        let switch_overlay = self.switch_overlay_element(cx, canvas);

        // 外层：PDF 主体铺满画布。目录已统一由侧边栏提供，此处不再有内部目录面板。
        let root = div()
            .id("pdf-viewer")
            .debug_selector(|| "pdf-viewer".into())
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(canvas)
            .child(
                div()
                    .id("pdf-main")
                    .debug_selector(|| "pdf-main".into())
                    // 右：PDF 页面主体。flex 行里填满剩余宽度；min_w(0) 允许其压缩到内容
                    // 最小宽以下——否则自动最小尺寸=页面列宽(~880px)，滚动条叠层越出窗口
                    // 右侧（横向条的右半不可见）且 bounds/比例与窗口脱节。
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .relative()
                    .child(body)
                    .child(
                        div()
                            .id("pdf-scrollbar-overlay")
                            .debug_selector(|| "pdf-scrollbar-overlay".into())
                            .absolute()
                            .inset_0()
                            // wave5：网格顶栏贴网格滚动容器顶端——overlay 顶偏工具栏高，滚动条
                            // 轨道与滚动容器可视区对齐（否则条长多出工具栏高一段，观感错位）。
                            .when(self.grid_mode, |this| this.top(px(GRID_TOOLBAR_H)))
                            // 滚动条绑定**当前活动滚动句柄**：单列跑 `scroll`、网格跑独立
                            // `grid_scroll`（两者状态互不干扰；网格无横向溢出故无横向条）。
                            .child(
                                Scrollbar::vertical(if self.grid_mode {
                                    &self.grid_scroll
                                } else {
                                    &self.scroll
                                })
                                .mode(ScrollbarMode::Always)
                                .viewport_from_layout(),
                            )
                            // 横向滚动条：仅单列（窗口过窄/放大超宽时 scroll 容器内容宽于
                            // 视口，横向溢出可滚；网格卡长按视口排布无横向溢出）。
                            .when(!self.grid_mode, |this| {
                                this.child(
                                    Scrollbar::horizontal(&self.scroll)
                                        .mode(ScrollbarMode::Always)
                                        .viewport_from_layout(),
                                )
                            }),
                    ),
            )
            .when_some(sel_overlay, |this, o| this.child(o))
            // 切换轻过渡覆盖层置顶（在三路 body 与滚动条之上）；零监听 → 事件透传。
            .when_some(switch_overlay, |this, m| this.child(m))
            .into_any_element();
        root
    }
}

impl PdfViewer {
    /// 错误 / 加载中的居中占位文本（两分支同构，仅文案不同）。
    /// DOM 与旧手写版本逐字一致（size_full flex 居中 + 14px + `page_border` 色），
    /// 改由 [`ui::centered_placeholder`] 承载（Pattern 1.1 收敛）。
    fn pdf_placeholder_body(text: &str, page_border: Hsla) -> gpui::AnyElement {
        ui::centered_placeholder(text)
            .color(page_border)
            .into_any_element()
    }

    /// 模式切换轻过渡**根覆盖层**：`div#pdf-switch-overlay`（absolute inset_0 overflow_hidden，
    /// root 覆盖层坐标）内逐页 `div#pdf-switch-page-{i}`（absolute left/top/w/h = **当前插值
    /// 矩形 `cur`**——Path-K 滑动中 = `mix(from,to,smoothstep)`，pump 每帧预存、渲染只读不
    /// 重算）+ 内容（`img(ImageSource::Render)`，`object-fit: contain` 等比居中 + 重着色参数；
    /// 或**纸白兜底** `div#pdf-switch-ph-{i}`）。每页盒下垫 **body 同源纸色**（Path-K B4）——
    /// letterbox 区（contain 留白）也显示纸色而非画布色，与 body 占位同源。
    ///
    /// **内容恒为图（宁糊不白，Folio 语义翻转）**：每页内容 = 当前活底图（旧态捕捉快照 +
    /// 新态原位升级的读侧 `page_base_image` / 网格位图链，**低清 > 白卡**，任何档有图即画）；
    /// 仅当该页任何档都无图才回 `placeholder_paper_bg`（= 与 body 占位同源同色，非新增白卡
    /// ——旧 morph 的「img=None 白卡占位条目」是败笔，已退役）。
    ///
    /// **不透明遮罩（单影）**：body 恒渲染（从不抑制），本覆盖层 = 不透明画布底 + 快照页图，
    /// 把重排中的 body 盖住；滑动到位且目标带 body 同链就绪（或 `SLIDE+UNVEIL` 静候到点）
    /// 后整层硬摘。覆盖层零监听 → 事件透传（K15）。id 前缀不与底层 `pdf-page-{i}` 祖先链
    /// 冲突。无会话 / 空页 → `None`（不生成）。
    ///
    /// **Folio 进网格（2026-12-03）**：每页盒叠 `.opacity(pg.alpha)`（浏览页恒 1、视口外页
    /// 0 淡入到格）；只画 `cur ∩ ov.viewport` 的页（全页 capture 时视口外页不绘，防大头白
    /// 白绘制）——viewport 由 pump 每帧写（root 坐标 = 窗口）。
    fn switch_overlay_element(&self, _cx: &App, canvas: Hsla) -> Option<gpui::AnyElement> {
        let ov = self.switch_overlay.as_ref()?;
        if ov.pages.is_empty() {
            return None;
        }
        // GPU 重着色通道：源位图可能为 raw 原图（着色在 GPU 绘制时），覆盖层同携带
        // 重着色参数防切换帧闪回未着色。CPU 路径直传最终着色图（recolor 参数为 None 无效果）。
        let gpu_params = if self.gpu_recolor {
            self.recolor.map(crate::recolor::to_image_recolor)
        } else {
            None
        };
        // B4（Path-K）：每页盒下垫 body 同源纸色（letterbox 区不露画布），再叠 img/占位。
        let paper = placeholder_paper_bg(self.recolor);
        let mut container = div()
            .id("pdf-switch-overlay")
            .debug_selector(|| "pdf-switch-overlay".into())
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(canvas);
        for pg in &ov.pages {
            let r = pg.cur;
            // Folio：只画 cur 与视口相交的页（进网格全页 capture 的出路；阅读/退网格带
            // capture 页都在视口内 → 该裁全为 no-op）。视口未初始化（w/h 0）→ 不裁（直画，
            // 与既有行为一致；正常 pump 必先写）。
            if ov.viewport.w > 0.0
                && ov.viewport.h > 0.0
                && !super::switch::rect_intersects(r, ov.viewport)
            {
                continue;
            }
            let content: gpui::AnyElement = match &pg.img {
                Some(image) => img(ImageSource::Render(image.clone()))
                    .w(px(r.w))
                    .h(px(r.h))
                    .object_fit(ObjectFit::Contain)
                    .recolor(gpu_params)
                    .into_any_element(),
                // 该页任何档都无图 → 纸白兜底（与 body 占位同源同色、无文字，非新增白卡）。
                None => {
                    self.obs
                        .last_placeholder_paper
                        .set(Some(placeholder_paper_bg(self.recolor)));
                    div()
                        .id(SharedString::from(format!("pdf-switch-ph-{}", pg.page)))
                        .debug_selector(move || format!("pdf-switch-ph-{}", pg.page))
                        .size_full()
                        .child(placeholder_bg_element(placeholder_paper_bg(self.recolor)))
                        .into_any_element()
                }
            };
            container = container.child(
                div()
                    .id(SharedString::from(format!("pdf-switch-page-{}", pg.page)))
                    .debug_selector(move || format!("pdf-switch-page-{}", pg.page))
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .overflow_hidden()
                    .bg(paper)
                    // Folio 进网格透明度（浏览页恒 1、视口外页淡入）；阅读/退网格恒 1。
                    .opacity(pg.alpha)
                    .child(content),
            );
        }
        Some(container.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::tiles_layer_allowed;

    /// S 系列「同帧不混叠」门控纯函数表（R1/R2/R3）：
    /// 旧底 + 部分瓦片 → 禁止；当前密度 cover / 全新页（无底）/ 瓦片整组就位 → 允许。
    #[test]
    fn tiles_layer_allowed_only_uniform_density_or_full_group() {
        // R1 核心不变式：无当前密度 cover、有底图（旧/低密度）、瓦片**部分**到达 → 禁止绘制。
        assert!(
            !tiles_layer_allowed(false, true, false),
            "旧密度底图 + 部分瓦片：宁糊不混，禁止本帧出现瓦片层"
        );
        // R2 原子换：组齐全（全部可见格在槽）→ 允许一次全量呈现。
        assert!(
            tiles_layer_allowed(false, true, true),
            "底图旧但不混叠：整组一次换允许"
        );
        // 允许三例外：
        assert!(
            tiles_layer_allowed(true, true, false),
            "当前密度 cover 在位 → 底图与瓦片同密度，无密度差可混叠"
        );
        assert!(
            tiles_layer_allowed(false, false, false),
            "全无底图 → 全新页保持逐片流式（R3）"
        );
        assert!(tiles_layer_allowed(true, false, false), "cover 在位即允许");
        assert!(tiles_layer_allowed(true, true, true), "全满足当然允许");
    }

    /// P0 判别式（缩放文字抖动消除线）：缩放手势期底图密度**恒为满密**（prev_cover），
    /// 不降级 0.5 预览。模拟 armed 首帧 `relocate_stale_zoomed_covers`（cover=None、
    /// prev_cover=手势前满密封面）后的 0/1/2/3 帧，每帧到达一枚「当前档 0.5 密度
    /// preview」→ 底图选择必须每帧都返回 prev_cover Arc（Arc::ptr_eq 锁**位图身份**，
    /// K173 防假绿——撤掉 `page_base_image` 优先级（preview 排到 prev_cover 前）→ 底图
    /// 身份每帧切到 preview → 红）。手势期密度不回灌、同帧同页恒单一密度。
    #[test]
    fn zoom_gesture_base_density_stays_constant() {
        let mk = |ch: u8| crate::render_image_from_bgra(vec![ch, ch, ch, 255], 1, 1).expect("位图");
        let prev_cover = mk(0x30); // 手势前满密度旧封面（relocate 迁入 prev_cover 并全程保持）
        let mid = mk(0x40);
        let thumb = mk(0x50);
        for frame in 0..4 {
            // 每帧一枚新档 0.5 密度 preview（模拟手势期逐帧派发/回传），恒不得顶替满密底。
            let preview = mk(0x01 + frame as u8);
            let base = super::page_base_image(
                None,              // cover_now：armed relocate 已 cover=None
                Some(&prev_cover), // cover_stale：prev_cover 桥恒在槽
                Some(&preview),    // 0.5 预览
                Some(&mid),
                Some(&thumb),
            )
            .expect("手势期有 prev_cover 必有底图");
            assert!(
                std::sync::Arc::ptr_eq(&base, &prev_cover),
                "帧 {frame}：手势期底图必须恒为满密 prev_cover（0.5 preview 不得顶替）"
            );
        }
        // 对称守卫：无 prev_cover（无桥页）→ 0.5 preview 才作底（正确兜底，不落「加载中」）。
        let preview = mk(0x11);
        let base = super::page_base_image(None, None, Some(&preview), Some(&mid), Some(&thumb))
            .expect("无桥页 preview 兜底");
        assert!(
            std::sync::Arc::ptr_eq(&base, &preview),
            "无桥页应回落到 preview 而非占位"
        );
    }

    /// P2 判别式（缩放文字抖动消除线）：settle 收口整窗**同帧同密度**。多页可见窗逐页跑
    /// 「同帧不混叠」门控，核心不变式 = 任何「旧/低密度底 + 瓦片部分到达」的页一律整页回
    /// 旧底（部分瓦片**永不上屏**）——多页窗内页间**不先分锐**（B 整组就位才一次换、A 部分
    /// 到达就按住），永不出现「某页一半锐一半糊」。撤掉门控（恒允许部分瓦片上屏）→ 混叠
    /// 页出现 → 红。
    #[test]
    fn zoom_settle_swaps_whole_window_same_density() {
        use super::tiles_layer_allowed;
        // 多页可见窗：每页 (cover_now, base, group_complete, 期望瓦片上屏)。
        let window: [(&str, bool, bool, bool, bool); 4] = [
            ("A 部分瓦片", false, true, false, false), // 旧底+部分 → 整页旧底
            ("B 整组就位", false, true, true, true),   // 整组 → 整页一次换
            ("C 当前密 cover", true, true, false, true), // 同密度 cover → 可画
            ("D 全新页", false, false, false, true),   // 无底 → 逐片流式
        ];
        for (name, cover_now, base, group, want) in window {
            assert_eq!(
                tiles_layer_allowed(cover_now, base, group),
                want,
                "{name}:同帧密度门控应一致"
            );
        }
        // 抗假绿（K173）：凡「有旧底」的页，本帧瓦片是否上屏必须与「整组就位」**严格同相**
        // ——部分到达页恒 false、整组页恒 true，窗内绝不出现部分瓦片。
        for (name, cover_now, base, group, _) in window {
            if !cover_now && base {
                assert_eq!(
                    tiles_layer_allowed(cover_now, base, group),
                    group,
                    "{name}:有旧底时瓦片上屏必须与整组就位严格一致"
                );
            }
        }
    }

    /// **D1（2026-12-01 用户反馈 1）占位底色单一来源 = 重着色后纸色**：`placeholder_paper_bg`
    /// 对 Night/Eye/Parchment 三档返回重着色纸色（逐字节对照运行时 `rgb(hex).into()`，防常量
    /// 机复刻漂移改像素），无重着色返回白纸（Folio 一致）。判别 = 改回恒白
    /// `PDF_PAPER_BG_LIGHT` → 三档断言红（序：先红后绿）。
    #[test]
    fn placeholder_paper_bg_follows_recolor() {
        use crate::recolor::RecolorParams;
        let night = RecolorParams {
            bg: [0x20, 0x20, 0x20],
            ink: None,
        };
        let eye = RecolorParams {
            bg: [0xC7, 0xED, 0xCC],
            ink: None,
        };
        let parch = RecolorParams {
            bg: [0xFB, 0xF0, 0xD9],
            ink: None,
        };
        let expect = |hex: u32| -> gpui::Hsla { gpui::rgb(hex).into() };
        assert_eq!(super::placeholder_paper_bg(Some(night)), expect(0x202020));
        assert_eq!(super::placeholder_paper_bg(Some(eye)), expect(0xC7EDCC));
        assert_eq!(super::placeholder_paper_bg(Some(parch)), expect(0xFBF0D9));
        assert_eq!(super::placeholder_paper_bg(None), gpui::white());
        // 占位元素构造是**纯 no-text 底**（K153 单点：三处占位共用，绝不含文字/子元素）。
        let el = super::placeholder_bg_element(super::placeholder_paper_bg(None));
        let _ = el;
    }

    /// **E1（3a）判别**：`page_hits_range` 二分切片与「线性全量扫 + 页过滤」逐页恒等。
    /// 构造多页命中序列（页号升序）、对每个页号（含缺页/首末页/越界/单元素页/页内多命中）
    /// 对拍线性引用——判别式：把 3a 的二分定位换回线性过滤实现 → 断言结果不一致 → 红。
    #[test]
    fn search_page_hit_range_slices_matches_like_linear_reference() {
        use super::overlays::page_hits_range;
        let mk = |page: usize, i: usize| crate::PdfSearchHit {
            page,
            start: i,
            end: i + 1,
            snippet: String::new(),
        };
        // 页号升序命中流 {0,0,1,1,1,3,5,5,9}（缺 2/4/6/7/8 → 空区间）
        let matches = vec![
            mk(0, 0),
            mk(0, 1),
            mk(1, 0),
            mk(1, 1),
            mk(1, 2),
            mk(3, 0),
            mk(5, 0),
            mk(5, 1),
            mk(9, 0),
        ];
        // 线性引用：全量 enumerate + page 过滤 → 全局下标序列
        let linear = |page: usize| -> Vec<usize> {
            matches
                .iter()
                .enumerate()
                .filter(|(_, h)| h.page == page)
                .map(|(i, _)| i)
                .collect()
        };
        for page in 0..=10 {
            let slice: Vec<usize> = page_hits_range(&matches, page).collect();
            assert_eq!(slice, linear(page), "page={page}: 二分切片应与线性扫恒等");
        }
        // 显式边界：缺页空区间 / 首页 / 末页 / 越界页 / 单元素页
        assert_eq!(page_hits_range(&matches, 2), 5..5, "缺页 → 空区间 [lo=hi]");
        assert_eq!(page_hits_range(&matches, 0), 0..2, "首页两命中");
        assert_eq!(page_hits_range(&matches, 9), 8..9, "末页单命中");
        assert_eq!(page_hits_range(&matches, 10), 9..9, "页号越界 → 空区间");
        let one = vec![mk(4, 0)];
        assert_eq!(page_hits_range(&one, 4), 0..1);
        assert_eq!(page_hits_range(&one, 3), 0..0);
        assert_eq!(page_hits_range(&one, 5), 1..1);
    }
}
