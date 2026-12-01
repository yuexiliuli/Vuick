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
/// 用意：渲染门 `cover_now`（`slot_cover` / morph 揭幕门）必须与派发侧对同一截断封面的
/// 密度结论**同相**——高倍（`render_scale > COVER_DENSITY_EPS_ZOOM`）下 cap 截断的 4.0
/// 糊封面**不得再被当 cover_now**，否则 `tiles_layer_allowed` 的「cover_now → 同密度 →
/// 允许部分瓦片上屏」豁免失效 → 新密度锐瓦片逐帧涌出盖在糊底上 = 每步缩放「糊（cap 底
/// 拉伸）→ 闪（锐瓦片密度跳变）→ 清晰」；改用本函数后 cap 糊封面被按旧底对待（宁糊不混
/// 组闸生效），只有整组瓦片到位才**整组原子换**。
///
/// morph.rs 揭幕门（`morph_body_base_bitmap` / `morph_body_current_density_cover`）与
/// continuous.rs `slot_cover` 全部走本函数，防 K153 两路分叉。低倍（`coverscale==scale`）
/// 与 cap 刀刃区（`(4.0, 4.06]`）行为与既有 `cover_scale` 等值判定逐值一致。
#[inline]
pub(crate) fn cover_serves_current_density(slot_cover_scale: f32, scale: f32) -> bool {
    crate::pdf::layout::cover_serves_scale(slot_cover_scale, scale)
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
/// 空瓦片即纯白纸、无「第 N 页 加载中」）。三处占位（continuous / grid / morph 白卡）共用
/// 同一 no-text 构造 = 单一来源，防一处改观感他处忘改（K153）；id / 定位由调用方挂
/// （网格 `pdf-grid-ph-{i}`、morph `pdf-morph-ph-{page}`）。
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
        // 模式切换动画覆盖层（2026-11-30 本线）：活跃时叠加三模式逐页形态变换（每帧
        // 插值矩形 + 缓存位图拉伸）；结束/取消后 `self.morph` 为 None → 不生成（回落新布局
        // body 呈现最终态）。**真单影**：morph 活跃期 body**恒渲染**（三路页卡照常物化，见
        // 各渲染路径的「body 恒渲染」注释——不抑制，base/瓦片常态预取），单影语义由本覆盖层
        // 的**不透明遮罩**（主题 canvas 底 + 飞行页图）保证 → 背景均匀、无「底图透窗」闪烁
        // （视觉契约 = Folio-Flow 不透明白底）。
        let morph_overlay = self.morph_overlay_element(cx, canvas);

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
            // 模式切换动画覆盖层置顶（在三路 body 与滚动条之上）；零监听 → 事件透传。
            .when_some(morph_overlay, |this, m| this.child(m));
        // 模式切换淡入沉降（slice3 简化版，2026-11-30 Folio 重构成 axios）：根层 opacity
        // 0.7→1 轻淡入 ~200ms ease-out，**仅非 morph 兜底切换**触发（`mode_switch_gen` 只在
        // 无 morph 会话的切换时自增，见 open/mod.rs/grid.rs）——morph 流程由不透明覆盖层承担
        // 视觉、根层恒 1.0。
        // ⚠️ 必须**全程挂载**（不能 `morph.is_none()` 时才挂 `else` 裸 root）：gpui
        // `AnimationElement` 状态只结转本帧访问者（vendor window.rs:1196-1203），morph 期
        // 该元素不在树、morph 结束重挂同 id → 全新 `AnimationState{start:now}`（vendor
        // animation.rs:392-396）→ opacity 骤 0.7 再淡回 = **完成瞬间整根骤暗闪烁**（Folio
        // 深研钉死根因）。全程挂载 + id 稳定（morph 切换不自增 gen）→ 状态停在 1.0、零重启。
        // 仅 opacity，不改布局几何（根层尺寸不变、AnimationElement 布局透明，不影响
        // rect/命中/滚动）；with_animation 自动尊重 reduce_motion（K12）；morph 活跃期根层
        // opacity 亦恒 1（gen 未自增 → 动画不重启，覆盖层不被叠加变暗）。
        use gpui::AnimationExt as _;
        root.with_animation(
            format!("pdf-mode-fade-{}", self.mode_switch_gen),
            gpui::Animation::new(std::time::Duration::from_millis(200))
                .with_easing(|t: f32| 1.0 - (1.0 - t).powi(3)),
            |el, v| el.opacity(0.7 + 0.3 * v),
        )
        .into_any_element()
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

    /// 模式切换动画**根覆盖层**（三模式逐页形态变换）：`div#pdf-morph`（absolute inset_0
    /// overflow_hidden，root 覆盖层坐标）内逐页 `div#pdf-morph-page-{i}`（absolute
    /// left/top/w/h = 本帧插值矩形）+ 内容（`img(ImageSource::Render)`，`object-fit: contain`
    /// ——等比居中，对齐 body 页卡/网格缩略图 letterbox、摘罩同位零 snap；缩放允许轻微
    /// 模糊，结束变清晰；或**浅色占位白卡** `div#pdf-morph-ph-{i}`）。
    /// 透明三态（双可见 1 / 离场 1−e / 进场 e）全程单调。
    /// 覆盖层零监听 → 事件透传（K15）。id 前缀不与底层 `pdf-page-{i}` 祖先链冲突
    /// （GlobalElementId 不同），无需 namespace。无会话 / 空页 → `None`（不生成）。
    ///
    /// **不透明遮罩**（2026-11-30 Folio 忠实重构）：body **从不抑制**（三路渲染恒常，见
    /// 三路页卡），本覆盖层是**不透明底 + 飞行页图** 的不透明遮罩，把下层 body 盖住 =
    /// 单影语义（非抑制）。背景 `.bg(canvas)` 恒不透明（画布色与根层 `pdf-viewer` 同源）——
    /// 过渡期靠它不透光，防「下层透露出残影/闪烁」。
    ///
    /// **白卡流水线**（2026-12-01 本线）：每帧对每页调 [`PdfViewer::morph_overlay_page_content`]
    /// **重读当前 body 同源内容**到当前插值矩形——满密就绪画满密（边飞边填、逐页变彩）、
    /// 未就绪画浅色占位白卡（绝不画低清缩略图当过渡内容）；占位→内容切换几何不跳（T4）。
    /// 摘罩重绑：几何完成后 pump 把各页 `pg.img` 重绑为 body 同一位图 Arc，overlay 末帧
    /// == body 首帧像素 → 零质量 pop。
    fn morph_overlay_element(&self, _cx: &App, canvas: Hsla) -> Option<gpui::AnyElement> {
        let morph = self.morph.as_ref()?;
        if morph.pages.is_empty() {
            return None;
        }
        // T4 GPU 重着色通道：源位图可能为 raw 原图（着色在 GPU 绘制时），覆盖层同携带
        // 重着色参数防动画帧闪回未着色。CPU 路径直传最终着色图（recolor 参数为 None 无效果）。
        let gpu_params = if self.gpu_recolor {
            self.recolor.map(crate::recolor::to_image_recolor)
        } else {
            None
        };
        let mut container = div()
            .id("pdf-morph")
            .debug_selector(|| "pdf-morph".into())
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(canvas);
        for pg in &morph.pages {
            let r = pg.rect;
            let opacity = pg.opacity;
            let content: gpui::AnyElement =
                match self.morph_overlay_page_content(pg, morph.reveal_pending) {
                    // `object-fit: contain`（2026-12-01 评审 K224 同位修复）：等比缩放居中 ==
                    // body 页卡/网格缩略图 contain 放置——阅读页（rect 纵横比==cover 纵横比）
                    // 任何插值帧 contain==fill（零影响）；网格旋转页 thumb 纵横比 ≠ 锚格盒 →
                    // body letterbox，overlay 同 letterbox 对齐，摘罩帧同位零 snap（原 Fill
                    // 强行拉伸整格盒 = 旋转页摘罩单帧跳）。
                    MorphOverlayContent::Image(image) => img(ImageSource::Render(image))
                        .w(px(r.w))
                        .h(px(r.h))
                        .object_fit(ObjectFit::Contain)
                        .recolor(gpu_params)
                        .into_any_element(),
                    // 未就绪占位（2026-12-01 用户反馈 1，本线）：底色 = 重着色后纸色（与就绪
                    // 内容零亮度跳变）、**无文字**（Folio 空瓦片纯纸）。该页满密内容就绪后下一
                    // 帧起被 Image 分支接管（T3 判别）；几何沿用同一插值矩形（不跳，T4）。
                    // id `pdf-morph-ph-{page}` 保留（morph 判别测试用 debug_bounds 断言存在）。
                    MorphOverlayContent::Placeholder => {
                        self.obs
                            .last_placeholder_paper
                            .set(Some(placeholder_paper_bg(self.recolor)));
                        div()
                            .id(SharedString::from(format!("pdf-morph-ph-{}", pg.page)))
                            .debug_selector(move || format!("pdf-morph-ph-{}", pg.page))
                            .size_full()
                            .child(placeholder_bg_element(placeholder_paper_bg(self.recolor)))
                            .into_any_element()
                    }
                };
            container = container.child(
                div()
                    .id(SharedString::from(format!("pdf-morph-page-{}", pg.page)))
                    .debug_selector(move || format!("pdf-morph-page-{}", pg.page))
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .opacity(opacity)
                    .overflow_hidden()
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
}
