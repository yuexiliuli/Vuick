//! PDF 阅读器子模块：页面叠加层纯几何 + 配色（选区 / 检索命中 / 待存注释 / 图片选中描框）。
//! 纯搬移自 `view/render.rs`（K205），逻辑逐字不变；跨子模块（continuous/paged）调用的
//! 函数升 `pub(super)`，仅本模块内用的配色函数保持私有。

use super::super::*;
use gpui::prelude::FluentBuilder as _;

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
    dim: (f32, f32),
    display_w: f32,
    scale: f32,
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
        let (x0, y_top) = pt_to_local(l, t, dim.0, dim.1, display_w, scale); // (left, top → 小 y)
        let (x1, y_bottom) = pt_to_local(r, b, dim.0, dim.1, display_w, scale); // (right, bottom → 大 y)
        let (x, y, w, h) = (x0, y_top, (x1 - x0).max(1.0), (y_bottom - y_top).max(1.0));
        out.push(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .bg(color)
                .into_any_element(),
        );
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
    dim: (f32, f32),
    display_w: f32,
    scale: f32,
    color: Hsla,
) -> Option<gpui::AnyElement> {
    let (sel_page, sel_obj) = selected?;
    if sel_page != page {
        return None;
    }
    let b = images?.iter().find(|b| b.obj_index == sel_obj)?;
    // 外框略外扩（视觉包住图片本身），PDF 点 → 卡片局部（同灰框 pad=2.0）。
    let pad = 2.0;
    let (x0, y_top) = pt_to_local(b.x0 - pad, b.y1 + pad, dim.0, dim.1, display_w, scale);
    let (x1, y_bottom) = pt_to_local(b.x1 + pad, b.y0 - pad, dim.0, dim.1, display_w, scale);
    Some(
        div()
            .absolute()
            .left(px(x0))
            .top(px(y_top))
            .w(px((x1 - x0).max(1.0)))
            .h(px((y_bottom - y_top).max(1.0)))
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
    dim: (f32, f32),
    display_w: f32,
    scale: f32,
) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    let strike_col = annot_strike_color();
    let under_col = annot_underline_color();
    for annot in pending.iter().filter(|a| a.page == page) {
        if annot.kind == AnnotKind::Highlight {
            for q in &annot.quads_pt {
                let (x0, y_top) = pt_to_local(q.x0, q.y1, dim.0, dim.1, display_w, scale);
                let (x1, y_bottom) = pt_to_local(q.x1, q.y0, dim.0, dim.1, display_w, scale);
                out.push(
                    div()
                        .absolute()
                        .left(px(x0))
                        .top(px(y_top))
                        .w(px((x1 - x0).max(1.0)))
                        .h(px((y_bottom - y_top).max(1.0)))
                        .bg(annot_highlight_color())
                        .into_any_element(),
                );
            }
        } else {
            // 删除线/下划线：细条厚度随显示缩放（~1.5pt），视宽随 quad 宽
            let bar_h = (scale * 1.5).clamp(1.0, 3.0);
            for q in &annot.quads_pt {
                let (x0, y_top) = pt_to_local(q.x0, q.y1, dim.0, dim.1, display_w, scale);
                let (x1, y_bottom) = pt_to_local(q.x1, q.y0, dim.0, dim.1, display_w, scale);
                let w = (x1 - x0).max(1.0);
                let h = (y_bottom - y_top).max(1.0);
                // 删除线 = 垂直中心细条（pt y 中点 → local）；下划线 = 贴底缘
                let y_bar = if annot.kind == AnnotKind::Strikeout {
                    let mid_pt = (q.y0 + q.y1) * 0.5;
                    let (_, y_mid) = pt_to_local(0.0, mid_pt, dim.0, dim.1, display_w, scale);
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
    dim: (f32, f32),
    display_w: f32,
    scale: f32,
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
    let (x0, y_top) = pt_to_local(min_x - pad, max_y + pad, dim.0, dim.1, display_w, scale);
    let (x1, y_bottom) = pt_to_local(max_x + pad, min_y - pad, dim.0, dim.1, display_w, scale);
    // 已收编：待存注释聚焦填充底 `ui::content_colors::PDF_ANNOT_FOCUS_FILL_GRAY`（rgba(0x6b6b6b14)
    // = 灰框同色相的低透明填充，与边框 `PDF_ANNOT_FRAME_GRAY` 配套）。
    Some(
        div()
            .absolute()
            .left(px(x0))
            .top(px(y_top))
            .w(px((x1 - x0).max(1.0)))
            .h(px((y_bottom - y_top).max(1.0)))
            .border_1()
            .border_color(annot_focus_frame_color())
            .bg(ui::content_colors::PDF_ANNOT_FOCUS_FILL_GRAY)
            .into_any_element(),
    )
}

/// 某页的检索命中高亮元素（**卡片局部**坐标，原点 = 卡片左上角，Y 向下）。
/// 命中区间经 [`selection_spans_pt`] 按行合并；激活命中（`idx == active`）用橙，其余用蓝。
#[allow(clippy::too_many_arguments)] // 检索叠加纯函数：几何/颜色参数互为正交
pub(super) fn search_overlays_for_page(
    page: usize,
    matches: &[PdfSearchHit],
    active: usize,
    text: Option<&PageText>,
    dim: (f32, f32),
    display_w: f32,
    scale: f32,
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
    for (idx, hit) in matches.iter().enumerate() {
        if hit.page != page {
            continue;
        }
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
            let (x0, y_top) = pt_to_local(l, t, dim.0, dim.1, display_w, scale);
            let (x1, y_bottom) = pt_to_local(r, b, dim.0, dim.1, display_w, scale);
            out.push(
                div()
                    .absolute()
                    .left(px(x0))
                    .top(px(y_top))
                    .w(px((x1 - x0).max(1.0)))
                    .h(px((y_bottom - y_top).max(1.0)))
                    .bg(color)
                    .into_any_element(),
            );
        }
    }
    out
}