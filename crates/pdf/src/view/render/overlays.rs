//! PDF 阅读器子模块：页面叠加层纯几何 + 配色（选区 / 检索命中 / 待存注释 / 图片选中描框）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；跨子模块（continuous/paged）调用的
//! 函数升 `pub(super)`，仅本模块内用的配色函数保持私有。

use super::super::*;
use gpui::prelude::FluentBuilder as _;

/// 叠加层几何基座：绝对定位 + 左上/宽高（PDF 点 → 卡片局部后的局部矩形）。
/// `w`/`h` 各 `.max(1.0)` 兜底——与 5 处叠加层（选区 / 图片描框 / 注释高亮 / 焦注释框 /
/// 检索命中）原逐字一致；底色 / 边框各异，由调用方链式追加（`.bg` / `.border_*`）。
/// 删除线/下划线用自定义细条高（非 `(y1-y0)`），故不走本 helper。
fn quad_el(x0: f32, y0: f32, x1: f32, y1: f32) -> gpui::Div {
    div()
        .absolute()
        .left(px(x0))
        .top(px(y0))
        .w(px((x1 - x0).max(1.0)))
        .h(px((y1 - y0).max(1.0)))
}

/// 选区背景色（半透蓝；深浅两版，与 markdown 预览同一套色值，视觉统一）。
/// 已收编：读 `ui::theme::ColorScheme::doc_selection_bg`（明暗两值 = 本函数收编前原值）。
pub(super) fn selection_color(cx: &App) -> Hsla {
    ui::theme::Theme::global(cx).colors.doc_selection_bg.into()
}

/// 某页的选区高亮元素（**卡片局部**坐标，原点 = 卡片左上角，Y 向下）：
/// - 整页覆盖（选区中间的页）→ 单个全卡矩形；
/// - 边界页 → 把 `chars[lo..=hi]` 按行合并（[`selection_spans_pt`]）成矩形条；
/// - 页不在选区 / 文本尚未缓存 → 空。
pub(super) fn selection_overlays_for_page(
    page: usize,
    selection: Option<((usize, usize), (usize, usize))>,
    geom: &OverlayGeom,
    text: Option<&PageText>,
    color: Hsla,
) -> Vec<gpui::AnyElement> {
    let Some(((lo_p, lo_c), (hi_p, hi_c))) = selection else {
        return Vec::new();
    };
    if lo_p > page || page > hi_p {
        return Vec::new();
    }
    if lo_p < page && page < hi_p {
        return vec![div().absolute().inset_0().bg(color).into_any_element()];
    }
    let Some(text) = text else {
        return Vec::new();
    };
    let n = text.chars.len();
    if n == 0 {
        return Vec::new();
    }
    let from = if page == lo_p { lo_c } else { 0 };
    let to = if page == hi_p { hi_c } else { n - 1 };
    let (lo, hi) = (from.min(to).min(n - 1), from.max(to).min(n - 1));
    if lo > hi {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (l, b, r, t) in selection_spans_pt(text, lo, hi) {
        let (x0, y_top) = geom.local(l, t); // (left, top → 小 y)
        let (x1, y_bottom) = geom.local(r, b); // (right, bottom → 大 y)
        out.push(quad_el(x0, y_top, x1, y_bottom).bg(color).into_any_element());
    }
    out
}

/// 检索命中（非激活）高亮色：半透蓝（与选区蓝区分度低一些）。
/// 已收编：`ui::content_colors::PDF_SEARCH_HIT_BLUE_{DARK,LIGHT}`（与编辑器查找弱黄
/// `editor_find_match_bg` 是不同色相/语义，勿混用）。
pub(super) fn search_hit_color(cx: &App) -> Hsla {
    if ui::theme::Theme::global(cx).is_dark() {
        ui::content_colors::PDF_SEARCH_HIT_BLUE_DARK
    } else {
        ui::content_colors::PDF_SEARCH_HIT_BLUE_LIGHT
    }
}

/// 检索激活命中的高亮色：橙（更醒目）。
/// 已收编：`ui::content_colors::PDF_SEARCH_ACTIVE_AMBER`（与 WYSIWYG 告警橙同 `0xf59e0b`
/// 色相、alpha 档不同，见该 token 注释）。
pub(super) fn search_active_color() -> Hsla {
    ui::content_colors::PDF_SEARCH_ACTIVE_AMBER
}

// ---- 待保存注释叠加层（P1：内存叠加渲染，零重载零闪烁；save() 才落盘）----

/// 待存高亮底色：半透明黄（叠在纸面之上、不遮正文；与写盘默认注释色同源系）。
/// 已收编：`ui::content_colors::PDF_ANNOT_HIGHLIGHT_YELLOW`。
fn annot_highlight_color() -> Hsla {
    ui::content_colors::PDF_ANNOT_HIGHLIGHT_YELLOW
}

/// 同页叠加层的「PDF 点 → 卡片局部」换算上下文（包1 1e）：`pt_to_local` 的内部中间量
/// （位图尺寸 `page_bitmap_size` + 显示高 `display_height`）对同页同 `scale`/`display_w`
/// 恒同值——页级**算一次**，本页簇内全部 quad/strike 经 [`Self::local`] 复用
/// （`pt_to_local_with_dims`），替代「每 quad 调 2-3 次 `pt_to_local` 各自重推」。
/// **`disp_h` 必须 = `display_height(dim, display_w)`（与 `pt_to_local` 内部同位、逐位同值），
/// 禁复用 continuous.rs 的 `card_h`**：分页 contain-fit 封顶下 `card_h`（`cell_h×zoom`，可被
/// 高度封顶）≠ `display_height(dim, card_w)`（纯纵横比），强并即几何漂移（K153 铁律）。
pub(super) struct OverlayGeom {
    page_pt_h: f32,
    display_w: f32,
    scale: f32,
    bmp: (u32, u32),
    disp_h: f32,
}

impl OverlayGeom {
    /// 由页尺寸 / 显示宽 / 缩放构造（与 `pt_to_local` 的 `scale.max(0.01)` 口径一致）。
    /// **前置条件（评审 NIT，包2 收口）**：调用方必须保证传入 `bmp = page_bitmap_size(dim,
    /// scale.max(0.01))`（即 `pt_to_local` 内部会算的那份位图尺寸）。当前唯一调用方
    /// continuous.rs 的 `scale = render_scale(...)` 恒 ≥0.5，故 `max(0.01)` 为 no-op 恒等
    /// （其 `bmp` 直接复用）；若未来出现 `scale < 0.01` 的调用方，须按上述公式构造再传入，
    /// 否则 y/x 位图分母会对不上 `pt_to_local`（几何漂移，K153）。
    pub(super) fn new(dim: (f32, f32), display_w: f32, scale: f32, bmp: (u32, u32)) -> Self {
        Self {
            page_pt_h: dim.1,
            display_w,
            scale: scale.max(0.01),
            bmp,
            disp_h: display_height(dim, display_w),
        }
    }
    /// `pt_to_local(px, py, ..)` 的复用变体：`bmp`/`disp_h` 已由构造时算好一次。
    fn local(&self, px: f32, py: f32) -> (f32, f32) {
        pt_to_local_with_dims(
            px,
            py,
            self.page_pt_h,
            self.display_w,
            self.scale,
            self.bmp,
            self.disp_h,
        )
    }
}

/// 待存删除线色：红（不透明细条）。
/// 已收编：`ui::content_colors::PDF_ANNOT_STRIKE_RED`（非 `colors.error` 具体值，勿强行映射）。
fn annot_strike_color() -> Hsla {
    ui::content_colors::PDF_ANNOT_STRIKE_RED
}

/// 待存下划线色：蓝（不透明细条）。
/// 已收编：`ui::content_colors::PDF_ANNOT_UNDERLINE_BLUE`。
fn annot_underline_color() -> Hsla {
    ui::content_colors::PDF_ANNOT_UNDERLINE_BLUE
}

/// 灰框（点击命中的待存注释包围盒）边框色：中性灰——与选中高亮蓝（`selection_color`）、
/// 检索命中蓝/橙、折叠/点击高亮等所有既有叠加色**均可区分**（仓库既有「点击 vs 折叠
/// 高亮颜色必须不同」先例同精神）。
/// 已收编：`ui::content_colors::PDF_ANNOT_FRAME_GRAY`（与 `scrollbar_thumb` `0x6060604a`
/// 非同一具体值，勿强行映射）。
fn annot_focus_frame_color() -> Hsla {
    ui::content_colors::PDF_ANNOT_FRAME_GRAY
}

/// 图片选中描框色：**青绿系** rgb(0x2E_CC_8F)（暗处/亮处两版同色阶，透明度区分）。
/// 选择依据：与既有叠加色全部**明显可分**——选区蓝（`0x4d6bfe`）、检索蓝/橙、注释
/// 灰框、折叠/点击高亮均非青绿（对立色相），且对深色图片底也醒目（亮青描框）。
/// 已收编：`ui::content_colors::PDF_IMAGE_SELECT_GREEN_{DARK,LIGHT}`。
pub(super) fn image_select_frame_color(cx: &App) -> Hsla {
    if ui::theme::Theme::global(cx).is_dark() {
        ui::content_colors::PDF_IMAGE_SELECT_GREEN_DARK
    } else {
        ui::content_colors::PDF_IMAGE_SELECT_GREEN_LIGHT
    }
}

/// 选中图片的描框叠加层（**卡片局部**坐标）：对 `(page, obj_index)` 命中的图片盒
/// 只画 1px 描边（**不盖任何底色**——图片内容颜色不得被选中高亮改变），盒外扩 2px
/// （同灰框 pad，视觉包住）。页图片盒未缓存 / 该页无选中图 → `None`。颜色由调用方经
/// [`image_select_frame_color`] 传入（与选区/检索叠加同款「渲染帧内取主题色」约定）。
#[allow(clippy::too_many_arguments)] // 几何/颜色参数互为正交，与 selection/search 叠加同构
pub(super) fn image_select_frame_overlay_for_page(
    page: usize,
    selected: Option<(usize, usize)>,
    images: Option<&Vec<PdfImageBox>>,
    geom: &OverlayGeom,
    color: Hsla,
) -> Option<gpui::AnyElement> {
    let (sel_page, sel_obj) = selected?;
    if sel_page != page {
        return None;
    }
    let b = images?.iter().find(|b| b.obj_index == sel_obj)?;
    // 外框略外扩（视觉包住图片本身），PDF 点 → 卡片局部（同灰框 pad=2.0）。
    let pad = 2.0;
    let (x0, y_top) = geom.local(b.x0 - pad, b.y1 + pad);
    let (x1, y_bottom) = geom.local(b.x1 + pad, b.y0 - pad);
    Some(
        quad_el(x0, y_top, x1, y_bottom)
            .border_1()
            .border_color(color)
            .into_any_element(),
    )
}

/// 某页的**待存注释**叠加层元素（卡片局部坐标，原点 = 卡片左上，Y 向下）：
/// - 高亮（Highlight）= 半透明黄整块填充 quad；
/// - 删除线（Strikeout）= 穿过 quad 垂直中心的细红条；
/// - 下划线（Underline）= 贴 quad 底缘的细蓝条。
///
/// 每条注释可多 quad（跨行选区）。quads 为 PDF 点（y up），经 `pt_to_local` 转卡片局部，
/// 与选区高亮/瓦片逐像素对齐（同一套几何管道）。
pub(super) fn pending_annot_overlays_for_page(
    page: usize,
    pending: &[PendingAnnot],
    geom: &OverlayGeom,
) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    let strike_col = annot_strike_color();
    let under_col = annot_underline_color();
    for annot in pending.iter().filter(|a| a.page == page) {
        if annot.kind == AnnotKind::Highlight {
            for q in &annot.quads_pt {
                let (x0, y_top) = geom.local(q.x0, q.y1);
                let (x1, y_bottom) = geom.local(q.x1, q.y0);
                out.push(
                    quad_el(x0, y_top, x1, y_bottom)
                        .bg(annot_highlight_color())
                        .into_any_element(),
                );
            }
        } else {
            // 删除线/下划线：细条厚度随显示缩放（~1.5pt），视宽随 quad 宽
            let bar_h = (geom.scale * 1.5).clamp(1.0, 3.0);
            for q in &annot.quads_pt {
                let (x0, y_top) = geom.local(q.x0, q.y1);
                let (x1, y_bottom) = geom.local(q.x1, q.y0);
                let w = (x1 - x0).max(1.0);
                let h = (y_bottom - y_top).max(1.0);
                // 删除线 = 垂直中心细条（pt y 中点 → local）；下划线 = 贴底缘
                let y_bar = if annot.kind == AnnotKind::Strikeout {
                    let mid_pt = (q.y0 + q.y1) * 0.5;
                    let (_, y_mid) = geom.local(0.0, mid_pt);
                    y_mid - bar_h * 0.5
                } else {
                    y_top + h - bar_h
                };
                let color = if annot.kind == AnnotKind::Strikeout {
                    strike_col
                } else {
                    under_col
                };
                out.push(
                    div()
                        .absolute()
                        .left(px(x0))
                        .top(px(y_bar))
                        .w(px(w))
                        .h(px(bar_h))
                        .bg(color)
                        .into_any_element(),
                );
            }
        }
    }
    out
}

/// 某页的「灰框」焦注释包围盒（卡片局部坐标）：点击命中的那条注释的全部 quads 取
/// 外接矩形，画灰色边框框住文字区域（点非注释文字则无框）。`None` = 本页无焦注释。
pub(super) fn annot_focus_frame_overlay_for_page(
    page: usize,
    focused: Option<u64>,
    pending: &[PendingAnnot],
    geom: &OverlayGeom,
) -> Option<gpui::AnyElement> {
    let annot = pending
        .iter()
        .find(|a| a.page == page && Some(a.id) == focused)?;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for q in &annot.quads_pt {
        min_x = min_x.min(q.x0.min(q.x1));
        max_x = max_x.max(q.x0.max(q.x1));
        min_y = min_y.min(q.y0.min(q.y1));
        max_y = max_y.max(q.y0.max(q.y1));
    }
    if !(min_x.is_finite()) {
        return None;
    }
    // 外框略外扩（视觉包住高亮条），PDF 点 → 卡片局部
    let pad = 2.0;
    let (x0, y_top) = geom.local(min_x - pad, max_y + pad);
    let (x1, y_bottom) = geom.local(max_x + pad, min_y - pad);
    // 已收编：待存注释聚焦填充底 `ui::content_colors::PDF_ANNOT_FOCUS_FILL_GRAY`（rgba(0x6b6b6b14)
    // = 灰框同色相的低透明填充，与边框 `PDF_ANNOT_FRAME_GRAY` 配套）。
    Some(
        quad_el(x0, y_top, x1, y_bottom)
            .border_1()
            .border_color(annot_focus_frame_color())
            .bg(ui::content_colors::PDF_ANNOT_FOCUS_FILL_GRAY)
            .into_any_element(),
    )
}

/// 某页命中切片 `[lo, hi)`（**页号升序**前提，见 [`PdfSearchResults::hits`] 注释——worker
/// 按页序逐页追加命中）：`partition_point` 二分定位 → 每可见页从「对全量 O(M) 每帧过滤」
/// 降到「O(log M + k)」（M = 全部命中 ≤ `SEARCH_MAX_HITS`，k = 本页命中数，可见页多、命中
/// 少时迭代次数显著下降）。返回的 `idx ∈ [lo, hi)` 是 `matches` **全局下标**（`active`
/// 比较语义与旧全量扫 `enumerate` 逐字一致）。
pub(super) fn page_hits_range(matches: &[PdfSearchHit], page: usize) -> std::ops::Range<usize> {
    let lo = matches.partition_point(|h| h.page < page);
    let hi = matches.partition_point(|h| h.page <= page);
    lo..hi
}

/// 某页的检索命中高亮元素（**卡片局部**坐标，原点 = 卡片左上角，Y 向下）。
/// 命中区间经 [`selection_spans_pt`] 按行合并；激活命中（`idx == active`）用橙，其余用蓝。
#[allow(clippy::too_many_arguments)] // 检索叠加纯函数：几何/颜色参数互为正交
pub(super) fn search_overlays_for_page(
    page: usize,
    matches: &[PdfSearchHit],
    active: usize,
    text: Option<&PageText>,
    geom: &OverlayGeom,
    hit_color: Hsla,
    active_color: Hsla,
) -> Vec<gpui::AnyElement> {
    let Some(text) = text else {
        return Vec::new();
    };
    let n = text.chars.len();
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    // E1（3a）：matches 页号升序 → 二分定位本页命中切片，只迭代本页 k 个
    // （旧实现每可见页全扫 ≤1000 命中再逐条 page 过滤）。
    for idx in page_hits_range(matches, page) {
        let hit = &matches[idx];
        let lo = hit.start.min(n);
        let hi = hit.end.saturating_sub(1).min(n - 1);
        if lo > hi {
            continue;
        }
        let color = if idx == active {
            active_color
        } else {
            hit_color
        };
        for (l, b, r, t) in selection_spans_pt(text, lo, hi) {
            let (x0, y_top) = geom.local(l, t);
            let (x1, y_bottom) = geom.local(r, b);
            out.push(quad_el(x0, y_top, x1, y_bottom).bg(color).into_any_element());
        }
    }
    out
}