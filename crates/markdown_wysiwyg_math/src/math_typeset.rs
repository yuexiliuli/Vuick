// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Vuick contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <https://www.gnu.org/licenses/>.

//! LaTeX 数学排版（参考 zorite-main 的 `ratex-gpui/src/render.rs`）：`parse → layout →
//! render` 用 RaTeX（KaTeX 字体，纯 CPU 光栅）把 `$$…$$` / `$…$` 排版成
//! `gpui::RenderImage`，取代原来的 Unicode 近似（`∫₋∞∞`、`√(…)`、`a/b` 等真实排版）。
//!
//! RaTeX 只暴露 PNG 编码器；我们把 PNG 解码回像素后重着色：RaTeX 输出黑底白字→不透明，
//! 我们把「明度反转」作为字形 alpha、填充宿主正文色，公式就融入任何主题。
//! 与 zorite 完全同构，仅裁剪掉 `ratex-gpui` 的编辑/光标部分、只留显示管线。

use gpui::{Hsla, RenderImage, Rgba};
use kimg::{Frame, RgbaImage};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_parser::parse;
use ratex_render::{RenderOptions, render_to_png};
use std::sync::Arc;

use crate::MAX_MATH_INPUT_CHARS;

/// 光栅位图单边策略上限（设备像素）：ratex `checked_pixmap_size` 只限总像素；
/// 这里保留 16384 单边上限兜底极端 1px 宽长条（防驱动纹理尺寸上限），
/// 主要预算仍由 [`MAX_RASTER_PIXELS`] 总像素上限承担（9000×100 等长矮公式不受限）。
const MAX_RASTER_WIDTH: u32 = 16384;
const MAX_RASTER_HEIGHT: u32 = 16384;
/// 光栅位图总像素硬上限（对应 64 MiB RGBA，与 ratex `MAX_PNG_PIXELS` 一致）：
/// 解码全量像素前即拒绝，防巨型分配。
const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;

/// 输入字符数上限检查（按 Unicode 字符计，与 `math_to_unicode` 共用同一 4096 边界）：
/// 超限返回 `false`，调用方安全回退 Unicode 文本，不做 parse/layout/render。
fn latex_within_input_limit(latex: &str) -> bool {
    latex.chars().take(MAX_MATH_INPUT_CHARS + 1).count() <= MAX_MATH_INPUT_CHARS
}

/// 输出尺寸/像素上限检查：0 边、单边超限、总像素超限均拒绝。
fn raster_limits_ok(w: u32, h: u32) -> bool {
    if w == 0 || h == 0 || w > MAX_RASTER_WIDTH || h > MAX_RASTER_HEIGHT {
        return false;
    }
    u64::from(w) * u64::from(h) <= MAX_RASTER_PIXELS
}

/// 按布局尺寸（em 单位）计算并检查输出像素尺寸：在调用 `render_to_png` 分配画布前，
/// 就拒绝超限公式（计算式与 ratex 内部 `checked_pixmap_size` 对齐，含 dpr clamp）。
/// 合法性语义同 ratex：`width >= 0`、`height/depth` 有限、`height + depth >= 0`
/// （`\raisebox{-1em}{x}` 等下移盒的 `height` 可为负，不能单独拒绝）。
fn checked_raster_dims(
    lbox_width: f64,
    lbox_height: f64,
    lbox_depth: f64,
    font_size: f32,
    padding: f32,
    dpr: f32,
) -> Option<(u32, u32)> {
    if !lbox_width.is_finite()
        || lbox_width < 0.0
        || !lbox_height.is_finite()
        || !lbox_depth.is_finite()
    {
        return None;
    }
    let total_h = lbox_height + lbox_depth;
    if !total_h.is_finite()
        || total_h < 0.0
        || !font_size.is_finite()
        || font_size <= 0.0
        || !padding.is_finite()
        || padding < 0.0
        || !dpr.is_finite()
        || dpr <= 0.0
    {
        return None;
    }
    let dpr = dpr.clamp(0.01, 16.0);
    let em_px = font_size * dpr;
    let pad_px = padding * dpr;
    let w = (lbox_width as f32 * em_px + 2.0 * pad_px).ceil();
    let h = (total_h as f32 * em_px + 2.0 * pad_px).ceil();
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    if w > u32::MAX as f32 || h > u32::MAX as f32 {
        return None;
    }
    let (w, h) = ((w as u32).max(1), (h as u32).max(1));
    raster_limits_ok(w, h).then_some((w, h))
}

/// 只读 PNG 头（IHDR）取宽高，不触发全量像素解码；供解码前输出分配护栏使用。
/// 完整性校验：PNG 签名、至少完整 IHDR 块（8 sig + 4 len + 4 type + 13 data + 4 crc = 33）、
/// IHDR chunk length 必须恰为 13（宽 4 + 高 4 + 位深/色型/压缩/滤波/隔行 5）。
fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if png.len() < 33
        || !png.starts_with(&PNG_SIG)
        || u32::from_be_bytes(png[8..12].try_into().ok()?) != 13
        || png.get(12..16) != Some(&b"IHDR"[..])
    {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((w, h))
}

/// 一个排版好的公式：位图 + 逻辑（pre-DPR）px 尺寸。
pub struct Rendered {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

/// 把 LaTeX 排版成 `RenderImage`（`font_size` 单位 px/em，`dpr` 设备像素比）。
/// `None` 当 LaTeX 解析/布局/光栅失败。`padding` 为排版边距（块用
/// [`config::math::MATH_PAD`]，行内用 [`config::math::INLINE_MATH_PAD`]——
/// 正文行高只有 ~19px，大边距会顶高小公式）。
pub fn render_latex_with_pad(
    latex: &str,
    font_size: f32,
    dpr: f32,
    color: Hsla,
    padding: f32,
) -> Option<Rendered> {
    let c: Rgba = color.into();
    let rgb = [
        (c.r * 255.0).round() as u8,
        (c.g * 255.0).round() as u8,
        (c.b * 255.0).round() as u8,
    ];
    // P2-① 唯一性：保留 Hsla 自带的 alpha（不再丢弃）；不透明色（alpha=1）字节恒等。
    let (bgra, w, h) = rasterize(latex, font_size, dpr, rgb, padding, c.a)?;
    let buf = RgbaImage::from_raw(w, h, bgra)?;
    Some(Rendered {
        image: Arc::new(RenderImage::new(vec![Frame::new(buf)])),
        // dpr 已由 rasterize 防御（≤0/NaN/Inf → None），此处除零/NaN 不可达。
        width: w as f32 / dpr,
        height: h as f32 / dpr,
    })
}

/// 与 gpui 无关的一半：LaTeX → BGRA 像素 + 像素尺寸。拆开以便无 gpui 上下文单测。
/// `alpha` ∈ [0,1]：字形透明度（= 颜色 alpha；1 = 不透明，与旧行为字节恒等）。
fn rasterize(
    latex: &str,
    font_size: f32,
    dpr: f32,
    rgb: [u8; 3],
    padding: f32,
    alpha: f32,
) -> Option<(Vec<u8>, u32, u32)> {
    // P2-① 唯一性：dpr ≤0 / NaN / ±Inf 直接失败（`device_pixel_ratio` 与像素换算不可用），
    // 防除零/NaN 尺寸污染下游布局。
    if !dpr.is_finite() || dpr <= 0.0 {
        return None;
    }
    // 入口护栏：超长输入 / 非法字号边距在 parse 前直接失败（安全回退 Unicode）。
    if !font_size.is_finite()
        || font_size <= 0.0
        || !padding.is_finite()
        || padding < 0.0
        || !latex_within_input_limit(latex)
    {
        return None;
    }
    let nodes = parse(latex).ok()?;
    let lbox = layout(&nodes, &LayoutOptions::default());
    // 不可信输入护栏：在 `to_display_list` 生成绘制项前校验输出工作量预算，
    // 防恶意 `\begin{array}{:c:}\rule{1em}{1000000000em}\end{array}` 等展开巨量
    // DisplayItem（先 OOM/挂死，输入长度上限拦不住）。
    validate_layout(&lbox).ok()?;
    let dl = to_display_list(&lbox);
    // 画布分配前护栏：按布局尺寸先拒绝超限输出，避免 render_to_png 分配巨型 pixmap。
    checked_raster_dims(dl.width, dl.height, dl.depth, font_size, padding, dpr)?;
    let opts = RenderOptions {
        font_size,
        padding,
        device_pixel_ratio: dpr,
        ..Default::default()
    };
    let png = render_to_png(&dl, &opts).ok()?;
    // 全量 RGBA 解码前护栏：先读 PNG 头尺寸，超限/畸形输出直接拒绝。
    let (png_w, png_h) = png_dimensions(&png)?;
    if !raster_limits_ok(png_w, png_h) {
        return None;
    }
    let rgba = kimg::load_from_memory(&png).ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    if !raster_limits_ok(w, h) || (w, h) != (png_w, png_h) {
        return None;
    }
    let mut bytes = rgba.into_raw();
    // RaTeX 光栅黑底白字 → 重着色为 `rgb`、透明底：像素明度反转成字形 alpha
    // （白底 → 0、黑字形 → 255），填 `rgb`。gpui RenderImage 是 straight（非预乘）
    // BGRA，颜色不能预乘，否则双倍变暗。
    let [r, g, b] = rgb;
    for px in bytes.as_chunks_mut::<4>().0 {
        let a = 255 - px[0]; // 灰度光栅：红通道即明度
        px[0] = b;
        px[1] = g;
        px[2] = r;
        // P2-① 唯一性：字形 alpha 乘颜色 alpha（透明主题色生效；alpha=1 时恒等）。
        px[3] = ((a as f32) * alpha).round() as u8;
    }
    Some((bytes, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::math::{INLINE_MATH_PAD as INLINE_PAD, MATH_PAD as PAD};

    #[test]
    fn rasterizes_to_nonempty_bgra() {
        // 与 zorite `ratex-gpui::render::rasterizes_to_nonempty_bgra` 同款：
        // 纯 CPU 光栅，无需 GPU/窗口，测试环境可直接跑。
        let (bytes, w, h) = rasterize(r"\int_{-\infty}^{\infty} e^{-x^2} dx = \sqrt{\pi}", 22.0, 2.0, [0, 0, 0], PAD, 1.0)
            .expect("renders integral");
        assert!(w > 0 && h > 0, "non-empty dims, got {w}x{h}");
        assert_eq!(bytes.len(), w as usize * h as usize * 4, "BGRA buffer matches dims");
        // 极限/分式/根号应该真的排出来（上下标不再是正文大小、分式有横线）——
        // 至少位图里有非全透明像素（不是纯空）。
        assert!(bytes.as_chunks::<4>().0.iter().any(|px| px[3] > 0), "glyph pixels present");
    }

    #[test]
    fn inline_pad_reduces_raster_height() {
        // 行内小 PAD 是真收益：`x^2` 在 PAD=8（≈22px 排 16px 边距）下高 ~35px，
        // 收紧到 INLINE_PAD=1.5 后 ≈24px 逻辑高 —— 正文 16px 字号缩放后贴住行高，
        // 不再把行撑高；超高算子（`\int`）另由 textstyle + 高度上限压制。
        let (_, _, h_big) = rasterize("x^2", 22.0, 2.0, [0, 0, 0], PAD, 1.0).unwrap();
        let (_, _, h_tight) = rasterize("x^2", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        assert!(
            h_tight < h_big,
            "行内小 PAD 应显著降高：{h_tight} < {h_big}"
        );
        // 行内缩放后（fs=16 → ×16/22=0.727）应贴住正文行高（≈19px）。
        let scaled = h_tight as f32 / 2.0 * (16.0 / 22.0);
        assert!(scaled < 19.0 + 1.0, "x^2 行内高应 ≤ 行高：{scaled:.1}");
    }

    #[test]
    fn textstyle_shrinks_only_big_operators_not_body() {
        // 用户实测：`$\int_0^1 x^2 dx = \tfrac{1}{3}$` 整图缩放把正文也压小了。
        // 正解 = 行内用 `\textstyle …` 排版：`\int` 极限转上下标、算子变小（h 58→34），
        // `x^2 dx` 等正文字体原样（宽 126→118 只是算子收紧，非整体缩）。
        let (_, w_plain, h_plain) =
            rasterize(r"\int_0^1 x^2 dx = \tfrac{1}{3}", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        let (_, w_ts, h_ts) = rasterize(
            r"\textstyle \int_0^1 x^2 dx = \tfrac{1}{3}",
            22.0,
            2.0,
            [0, 0, 0],
            INLINE_PAD,
            1.0,
        )
        .unwrap();
        assert!(
            h_ts < h_plain,
            "textstyle 应把带上下限的大算子高度压下来：{h_ts} < {h_plain}"
        );
        // 高度降幅主要来自算子；正文字符保持同字号（宽度应接近，仅算子收紧）。
        assert!(
            (w_plain as f32 - w_ts as f32) <= (w_plain as f32) * 0.2,
            "宽度不应大幅缩小（那才是整图缩放）：{w_plain} → {w_ts}"
        );
        // 无算子公式包 textstyle 高度几乎不变（小公式不被改；±3 逻辑 px 容差内）。
        let (_, _, h_x) = rasterize("x^2", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        let (_, _, h_tsx) =
            rasterize(r"\textstyle x^2", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        assert!(
            (h_tsx as i32 - h_x as i32).abs() <= 6,
            "`x^2` 包 textstyle 高度应基本不变：{h_x} → {h_tsx}"
        );
    }

    #[test]
    fn dpr_scales_pixels() {
        let (_, w1, _) = rasterize("x", 22.0, 1.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        let (_, w2, _) = rasterize("x", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        assert!(w2 > w1, "2x DPR yields more pixels ({w2} vs {w1})");
    }

    #[test]
    fn zero_or_non_finite_dpr_returns_none() {
        // P2-① 唯一性：dpr ≤0 / NaN / ±Inf 必须快速失败（防除零 / NaN 尺寸污染下游布局）。
        assert!(rasterize("x", 22.0, 0.0, [0, 0, 0], INLINE_PAD, 1.0).is_none());
        assert!(rasterize("x", 22.0, -1.0, [0, 0, 0], INLINE_PAD, 1.0).is_none());
        assert!(rasterize("x", 22.0, f32::NAN, [0, 0, 0], INLINE_PAD, 1.0).is_none());
        assert!(rasterize("x", 22.0, f32::INFINITY, [0, 0, 0], INLINE_PAD, 1.0).is_none());
        assert!(rasterize("x", 22.0, f32::NEG_INFINITY, [0, 0, 0], INLINE_PAD, 1.0).is_none());
    }

    #[test]
    fn alpha_scales_glyph_opacity_preserving_opaque() {
        // P2-① 唯一性：颜色 alpha 保留到字形透明度；alpha=1 与旧行为字节恒等。
        let (full, _, _) = rasterize("x", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).unwrap();
        let (half, _, _) = rasterize("x", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 0.5).unwrap();
        assert_eq!(full.len(), half.len(), "两遍光栅同尺寸");
        let fp = full.as_chunks::<4>().0;
        let hp = half.as_chunks::<4>().0;
        assert!(fp.iter().any(|px| px[3] > 0), "应有字形像素");
        for (f, h) in fp.iter().zip(hp.iter()) {
            if f[3] == 0 {
                assert_eq!(h[3], 0, "透明像素保持透明");
            } else {
                let expect = (f[3] as f32 * 0.5).round() as i32;
                assert!(
                    (h[3] as i32 - expect).abs() <= 1,
                    "alpha 应减半（±1 舍入）：{} → {}（期望 ≈ {expect}）",
                    f[3],
                    h[3]
                );
            }
        }
    }

    #[test]
    fn failed_latex_is_none() {
        // `\frac` 缺分母 → 布局失败，返回 None（调用方回退 Unicode 排版）。
        assert!(rasterize(r"\frac{1}", 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).is_none());
    }

    #[test]
    fn malicious_dashed_array_rejected_before_display_list() {
        // 恶意输入：虚线列分隔符 × 超高 rule 会让 to_display_list 生成巨量 DisplayItem。
        // 回归必须命中 validate_layout（先证 parse/layout 成功，避免 parse 拒绝造成假绿）。
        let malicious = r"\begin{array}{:c:}\rule{1em}{1000000000em}\end{array}";
        let nodes = parse(malicious).expect("恶意样例应可解析，确保命中 validate_layout");
        let lbox = layout(&nodes, &LayoutOptions::default());
        assert!(
            validate_layout(&lbox).is_err(),
            "validate_layout 应拒绝超限输出工作量"
        );
        let start = std::time::Instant::now();
        let out = rasterize(malicious, 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0);
        assert!(out.is_none(), "应在 to_display_list 前快速失败");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "校验必须快速返回，不能展开巨量 DisplayItem：{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn negative_raisebox_height_is_accepted() {
        // `\raisebox{-1em}{x}` 布局 height 可为负；按 ratex checked_pixmap_size 语义
        // 只要求 width>=0、height/depth 有限、height+depth>=0，不应被误拒。
        assert!(
            checked_raster_dims(1.0, -1.0, 2.0, 22.0, PAD, 2.0).is_some(),
            "负 height 但 height+depth>=0 应接受"
        );
        assert!(
            checked_raster_dims(1.0, 1.0, -2.0, 22.0, PAD, 2.0).is_none(),
            "height+depth<0 应拒绝"
        );
        assert!(checked_raster_dims(1.0, f64::NAN, 1.0, 22.0, PAD, 2.0).is_none());
        assert!(checked_raster_dims(1.0, 1.0, f64::INFINITY, 22.0, PAD, 2.0).is_none());
        let (bytes, w, h) = rasterize(
            r"\raisebox{-1em}{x}",
            22.0,
            2.0,
            [0, 0, 0],
            INLINE_PAD,
            1.0,
        )
        .expect("负 raisebox 应成功渲染");
        assert!(w > 0 && h > 0);
        assert_eq!(bytes.len(), w as usize * h as usize * 4);
    }

    #[test]
    fn overlong_latex_input_rejected_before_raster() {
        // 边界：字符数（非字节数）与 math_to_unicode 共用 4096 上限。
        // 用零宽 `{}` 构造超长输入：若入口拦截失效，它会因尺寸极小/零宽而非宽度被拒，
        // 从而能区分「入口拦截」与「尺寸上限拦截」（旧用例的 4097 个 x 会被超宽拒绝=假绿）。
        let near = "{}".repeat(MAX_MATH_INPUT_CHARS / 2);
        assert_eq!(near.chars().count(), MAX_MATH_INPUT_CHARS);
        assert!(latex_within_input_limit(&near));
        let over = "{}".repeat(MAX_MATH_INPUT_CHARS / 2 + 1);
        assert_eq!(over.chars().count(), MAX_MATH_INPUT_CHARS + 2);
        assert!(!latex_within_input_limit(&over));
        assert!(
            rasterize(&over, 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).is_none(),
            "零宽超长输入必须在入口直接失败"
        );
        // 近限零宽输入未被入口拦截且尺寸小：应能正常光栅，证明上面的 None 非尺寸拒绝。
        assert!(
            rasterize(&near, 22.0, 2.0, [0, 0, 0], INLINE_PAD, 1.0).is_some(),
            "近限零宽输入应可渲染"
        );
        // 多字节字符按字符计：4097 个 `α` 字节数更大，但字符数也越界。
        let multi = "α".repeat(MAX_MATH_INPUT_CHARS + 1);
        assert!(!latex_within_input_limit(&multi));
        assert!(latex_within_input_limit(&"α".repeat(MAX_MATH_INPUT_CHARS)));
    }

    #[test]
    fn raster_output_limits_and_png_header_guard() {
        // 演算：MAX_RASTER_WIDTH=16384、MAX_RASTER_PIXELS=16,777,216
        // 16384 × 1024 = 16,777,216（恰到上限，接受）；高度 +1 越界（拒绝）。
        let max_h_by_pixels = (MAX_RASTER_PIXELS / u64::from(MAX_RASTER_WIDTH)) as u32;
        assert_eq!(max_h_by_pixels, 1024);
        assert!(raster_limits_ok(MAX_RASTER_WIDTH, max_h_by_pixels));
        assert!(!raster_limits_ok(MAX_RASTER_WIDTH, max_h_by_pixels + 1));
        assert!(!raster_limits_ok(MAX_RASTER_WIDTH + 1, 1));
        assert!(!raster_limits_ok(1, MAX_RASTER_HEIGHT + 1));
        assert!(!raster_limits_ok(0, 1));
        assert!(!raster_limits_ok(1, 0));
        // 布局尺寸超限在 render_to_png 前被拒（不实际生成巨图）。
        assert!(checked_raster_dims(1.0e9, 1.0, 0.0, 22.0, PAD, 2.0).is_none());
        assert!(checked_raster_dims(1.0, 1.0e9, 0.0, 22.0, PAD, 2.0).is_none());
        assert!(checked_raster_dims(f64::INFINITY, 1.0, 0.0, 22.0, PAD, 2.0).is_none());
        assert!(checked_raster_dims(1.0, 1.0, 0.0, 22.0, PAD, 2.0).is_some());

        // 手工构造完整 33 字节 PNG IHDR 头（不生成图片）：chunk length 必须为 13。
        let png_header = |chunk_len: u32, w: u32, h: u32| {
            let mut b = vec![0u8; 33];
            b[..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
            b[8..12].copy_from_slice(&chunk_len.to_be_bytes());
            b[12..16].copy_from_slice(b"IHDR");
            b[16..20].copy_from_slice(&w.to_be_bytes());
            b[20..24].copy_from_slice(&h.to_be_bytes());
            b
        };
        let ok_png = png_header(13, 10, 20);
        let dims = png_dimensions(&ok_png).expect("有效 IHDR 应解析出尺寸");
        assert_eq!(dims, (10, 20));
        assert!(raster_limits_ok(dims.0, dims.1));
        let huge_png = png_header(13, MAX_RASTER_WIDTH + 1, 1);
        let huge_dims = png_dimensions(&huge_png).expect("IHDR 仍可解析");
        assert!(!raster_limits_ok(huge_dims.0, huge_dims.1));
        assert!(
            png_dimensions(&png_header(0, 10, 20)).is_none(),
            "IHDR chunk length=0 应拒绝"
        );
        assert!(png_dimensions(&png_header(12, 10, 20)).is_none());
        // 非 IHDR 类型拒绝：去掉 `type == "IHDR"` 检查会命中 `Some((10, 20))` 而变红。
        let mut wrong_type = png_header(13, 10, 20);
        wrong_type[12..16].copy_from_slice(b"IDAT");
        assert!(
            png_dimensions(&wrong_type).is_none(),
            "非 IHDR 块类型应拒绝"
        );
        assert!(png_dimensions(&[0u8; 24]).is_none());
        // 截断的 IHDR 不足 33 字节也应拒绝。
        assert!(png_dimensions(&ok_png[..24]).is_none());
    }

    #[test]
    fn raster_limits_accept_narrow_long_formula() {
        // 9000×100 长矮公式：旧单边 8192 会误拒；现单边 16384 + 总像素上限。
        assert!(raster_limits_ok(9000, 100));
        assert!(raster_limits_ok(100, 9000));
        assert!(raster_limits_ok(MAX_RASTER_WIDTH, 1));
        assert!(!raster_limits_ok(MAX_RASTER_WIDTH + 1, 1));
        assert!(!raster_limits_ok(1, MAX_RASTER_HEIGHT + 1));
        // 单边在限内但总像素超限 → 仍拒绝（依赖总像素预算）。
        assert!(!raster_limits_ok(MAX_RASTER_WIDTH, 2000));
        // 16384 × 2000 = 32,768,000 > 16,777,216。
        assert_eq!(u64::from(MAX_RASTER_WIDTH) * 2000, 32_768_000);
    }
}
