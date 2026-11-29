//! 网格旋转动画**纯内核**（S2）：任意角度的 CPU 位图旋转（双线性逆映射）+ 90° 整数步
//! 零采样精确转置 + 面积平均降采样。全部无副作用纯函数，便于单测。
//!
//! 旋转方向语义（本仓统一为**顺时针为正**，对齐 `pdf` 视图层 `rotate_pages` 的
//! `quarter=+1=CW 顺旋` 与 [`transpose_quarter`] 的 CW 语义）：`rotate_bgra_angle`/
//! `transpose_quarter` 接受的 `deg_cw`/`quarter` 均为**顺时针**步数。
//!
//! K215（双实现交叉对照锁源头）：`rotate_bgra_generic`（双线性逆映射，离散半像素中心）
//! 在 0°/90°/180°/270° 整数步处逐字节 == `transpose_quarter` 相应步——两条独立实现互相
//! 校验，方向语义以本模块 tests 的手工期望表为唯一源头。

/// 把 `src`（`luma=true` → w*h*1 R8 亮度；否则 w*h*4 BGRA）绕其中心旋转 `deg_cw` 度
/// （**顺时针为正**，与 `rotate_pages` quarter 语义一致），输出 **AABB 旋转包围盒**位图
/// `(ow, oh, bytes)`。逆映射 + 双线性采样，边界 clamp。
/// 离散半像素中心（`(w−1)/2` 等）→ 0°/90° 等整数步恰整像素采样，逐字节 == 恒等/转置。
/// 内部期望消费 ≤96px 低位副本（调用方经 [`downsample_max`] 降采样），性能预算见
/// `pdf` 视图层 `pump_grid_rotate_anim` 的 K199 探针。
///
/// **正向旋转矩阵**（y 向下屏幕坐标，视觉顺时针）：`R_cw(θ) = [cosθ, −sinθ; sinθ, cosθ]`
/// **逆映射**（dest → src）：`src = R_cw(−θ)·dest = [cosθ, sinθ; −sinθ, cosθ]·dest`，故
/// `sx = cosθ·vx + sinθ·vy + cx`、`sy = −sinθ·vx + cosθ·vy + cy`（见 [`rotate_bgra_generic`]）。
#[must_use]
pub fn rotate_bgra_angle(
    src: &[u8],
    w: u32,
    h: u32,
    luma: bool,
    deg_cw: f32,
) -> (u32, u32, Vec<u8>) {
    // 90° 整数步快道（不走三角）：按最近 quarter 落 `transpose_quarter`——既是性能快道
    // （动画 t≥1 终态 / 0°/180°/270° 直接零采样精确转置），也保证公开入口与转置语义
    // 逐字节一致（K215）。
    let norm = deg_cw.rem_euclid(360.0);
    let q = (norm / 90.0).round() as i32;
    if (norm - q as f32 * 90.0).abs() < 1e-2 {
        return transpose_quarter(src, w, h, luma, q.rem_euclid(4) as u8);
    }
    rotate_bgra_generic(src, w, h, luma, deg_cw)
}

/// 任意角度旋转**通用内核**（双线性逆映射，独立于 `transpose_quarter` 的第二实现，K215
/// 交叉对照用）：顺时针 `deg_cw` 度。输出 AABB 旋转包围盒 `(ow, oh, bytes)`。
///
/// AABB 尺寸推导（离散像素中心）：输入像素中心横跨 `[−(w−1)/2, (w−1)/2]`、纵跨
/// `[−(h−1)/2, (h−1)/2]`，旋转后四角点 x 跨度 = `(w−1)|cosθ| + (h−1)|sinθ|`、y 跨度 =
/// `(w−1)|sinθ| + (h−1)|cosθ|`；取 `ow = ceil(跨度x) + 1`（输出中心在 `(ow−1)/2`，包住
/// 全部旋转后像素中心且对称）。0°/90° 跨度恰为整数 → `ow=w / h`、逐字节 == 恒等/转置。
#[must_use]
pub(crate) fn rotate_bgra_generic(
    src: &[u8],
    w: u32,
    h: u32,
    luma: bool,
    deg_cw: f32,
) -> (u32, u32, Vec<u8>) {
    let bpp = if luma { 1usize } else { 4usize };
    let (w, h) = (w as usize, h as usize);
    let theta = deg_cw.to_radians();
    let (c, s) = (theta.cos(), theta.sin());
    let span_w = (w - 1) as f32 * c.abs() + (h - 1) as f32 * s.abs();
    let span_h = (w - 1) as f32 * s.abs() + (h - 1) as f32 * c.abs();
    // ow−1 = ceil(span)（输出中心在 (ow−1)/2，包住全部旋转后像素中心且对称）→ ow = ceil+1。
    // 整数步（0°/90°…）f32 cos(π/2)=−4.4e-8 非 0 → span 出现 ±1e-7 尾差；先「近整数吸附」
    // 到精确整（采样侧 c·vx 也在 f32 ULP 下 → fx/fy=0 逐字节 == 转置，K215 双实现仍独立）。
    let snap = |v: f32| {
        let r = v.round();
        if (v - r).abs() < 1e-3 {
            r
        } else {
            v
        }
    };
    let ow = (snap(span_w).ceil() as usize).max(1) + 1;
    let oh = (snap(span_h).ceil() as usize).max(1) + 1;
    let mut out = vec![0u8; ow * oh * bpp];
    let cx = (w - 1) as f32 * 0.5;
    let cy = (h - 1) as f32 * 0.5;
    let ox = (ow - 1) as f32 * 0.5;
    let oy = (oh - 1) as f32 * 0.5;
    for dy in 0..oh {
        let vy = dy as f32 - oy;
        for dx in 0..ow {
            let vx = dx as f32 - ox;
            let sx = c * vx + s * vy + cx;
            let sy = -s * vx + c * vy + cy;
            let x0 = (sx.floor() as isize).clamp(0, w as isize - 1) as usize;
            let y0 = (sy.floor() as isize).clamp(0, h as isize - 1) as usize;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let di = (dy * ow + dx) * bpp;
            for k in 0..bpp {
                let p00 = src[(y0 * w + x0) * bpp + k] as f32;
                let p10 = src[(y0 * w + x1) * bpp + k] as f32;
                let p01 = src[(y1 * w + x0) * bpp + k] as f32;
                let p11 = src[(y1 * w + x1) * bpp + k] as f32;
                let top = p00 + (p10 - p00) * fx;
                let bot = p01 + (p11 - p01) * fx;
                let v = top + (bot - top) * fy;
                out[di + k] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    (ow as u32, oh as u32, out)
}

/// 90° 整数步**零采样精确转置**（作动画终态 + [`rotate_bgra_angle`] 90° 快道 + K215 交叉
/// 对照参照）。`quarter` = **顺时针** 90° 步数（模 4）：0=原样、1=90°CW、2=180°、3=270°CW
/// （即 90°CCW）。`luma=true` → src 为 w*h*1（R8 亮度）；否则 w*h*4（BGRA）。返回
/// `(ow, oh, bytes)`：quarter 奇 → `(h, w)`；偶 → `(w, h)`。
///
/// 逆映射实现（y 向下、原点左上；行优先）：
/// - 90°CW：输出 `(dx, dy)` ← 输入 `(x = dy, y = h−1−dx)`
/// - 180°：输出 `(dx, dy)` ← 输入 `(x = w−1−dx, y = h−1−dy)`
/// - 270°CW：输出 `(dx, dy)` ← 输入 `(x = w−1−dy, y = dx)`
///
/// 语义自检（K215 锁源头，tests 用例手算 2×3 图案推演）：输入左上角在 CW90 后落输出
/// 右上角（顺时针转页面，整个旧顶边落新右边）。
#[must_use]
pub fn transpose_quarter(src: &[u8], w: u32, h: u32, luma: bool, quarter: u8) -> (u32, u32, Vec<u8>) {
    let bpp = if luma { 1usize } else { 4usize };
    let (w, h) = (w as usize, h as usize);
    let q = (quarter as i32).rem_euclid(4) as usize;
    if q == 0 {
        return (w as u32, h as u32, src.to_vec());
    }
    let (ow, oh) = if q % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; ow * oh * bpp];
    for dy in 0..oh {
        for dx in 0..ow {
            let (sx, sy) = match q {
                2 => (w - 1 - dx, h - 1 - dy),
                1 => (dy, h - 1 - dx),
                _ => (w - 1 - dy, dx),
            };
            let si = (sy * w + sx) * bpp;
            let di = (dy * ow + dx) * bpp;
            out[di..di + bpp].copy_from_slice(&src[si..si + bpp]);
        }
    }
    (ow as u32, oh as u32, out)
}

/// 面积平均降采样到 `max_w` 宽（保持纵横比；`w ≤ max_w` 原样返回）。`bpp` = 字节每像素
/// （luma=1 / bgra=4）。返回 `(nw, nh, bytes)`。旋转动画源的就地降采样（≤96px 低位副本）。
#[must_use]
pub fn downsample_max(src: &[u8], w: u32, h: u32, bpp: u32, max_w: u32) -> (u32, u32, Vec<u8>) {
    if w <= max_w || w == 0 || h == 0 {
        return (w, h, src.to_vec());
    }
    let nw = max_w.max(1) as usize;
    let nh = (((h as u64 * nw as u64) / w as u64).max(1)) as usize;
    let (w, h) = (w as usize, h as usize);
    let bpp = bpp as usize;
    let mut out = vec![0u8; nw * nh * bpp];
    for oy in 0..nh {
        let y0 = (oy * h) / nh;
        let y1 = (((oy + 1) * h) / nh).max(y0 + 1).min(h);
        for ox in 0..nw {
            let x0 = (ox * w) / nw;
            let x1 = (((ox + 1) * w) / nw).max(x0 + 1).min(w);
            let cnt = (x1 - x0) * (y1 - y0);
            let mut acc = [0u32; 4];
            let mut yy = y0;
            while yy < y1 {
                let row = yy * w;
                let mut xx = x0;
                while xx < x1 {
                    let base = (row + xx) * bpp;
                    let mut k = 0;
                    while k < bpp {
                        acc[k] += src[base + k] as u32;
                        k += 1;
                    }
                    xx += 1;
                }
                yy += 1;
            }
            let di = (oy * nw + ox) * bpp;
            let mut k = 0;
            while k < bpp {
                out[di + k] = (acc[k] / cnt as u32) as u8;
                k += 1;
            }
        }
    }
    (nw as u32, nh as u32, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S2 T5a.1（K177/K215 锁方向语义源头）：2×3 BGRA 图案的 `transpose_quarter` 全部 4 步，
    /// 逐字节对期望表（手算推演，注释见各步）。
    #[test]
    fn transpose_quarter_pattern_table() {
        // 图案 2×3（w=2, h=3）：行优先 `[a0 a1][b0 b1][c0 c1]`（a 行 = 页面顶部）。
        let a0 = [255u8, 0, 0, 255]; // r
        let a1 = [0u8, 255, 0, 255]; // g
        let b0 = [0u8, 0, 255, 255]; // b
        let b1 = [255u8, 255, 0, 255]; // y
        let c0 = [255u8, 0, 255, 255]; // m
        let c1 = [0u8, 255, 255, 255]; // c
        let mut src = Vec::new();
        for p in [&a0, &a1, &b0, &b1, &c0, &c1] {
            src.extend_from_slice(p);
        }
        // quarter=0 原样。
        let (ow, oh, out) = transpose_quarter(&src, 2, 3, false, 0);
        assert_eq!((ow, oh), (2, 3));
        assert_eq!(out, src, "0° = 原样");
        // quarter=1（90°CW，输出 3×2）：输出行 = 输入列**自底向上**当行。
        // 期望 flat = [c0, b0, a0, c1, b1, a1]（out(0,0)←in(0,2)=c0、out(1,0)←in(0,1)=b0、
        // out(2,0)←in(0,0)=a0；第二行 = 第二列：c1 b1 a1）。
        let (ow, oh, out) = transpose_quarter(&src, 2, 3, false, 1);
        assert_eq!((ow, oh), (3, 2), "90°CW 输出宽高互换");
        let mut exp = Vec::new();
        for p in [&c0, &b0, &a0, &c1, &b1, &a1] {
            exp.extend_from_slice(p);
        }
        assert_eq!(out, exp, "90°CW 应 = 列自底向上转置");
        // quarter=1 与旋转核 90° 交叉对照（K215 双实现）。
        let (ow, oh, rot) = rotate_bgra_generic(&src, 2, 3, false, 90.0);
        assert_eq!((ow, oh), (3, 2));
        assert_eq!(rot, exp, "旋转核 90° 应逐字节 == 转置 90°CW");
        // quarter=2（180°，宽高不变）：flat = [c1,c0, b1,b0, a1,a0]（双向翻转）。
        let (ow, oh, out) = transpose_quarter(&src, 2, 3, false, 2);
        assert_eq!((ow, oh), (2, 3));
        let mut exp = Vec::new();
        for p in [&c1, &c0, &b1, &b0, &a1, &a0] {
            exp.extend_from_slice(p);
        }
        assert_eq!(out, exp, "180° 应双向翻转");
        let (_, _, rot) = rotate_bgra_generic(&src, 2, 3, false, 180.0);
        assert_eq!(rot, exp, "旋转核 180° 应 == 转置 180°");
        // quarter=3（270°CW，输出 3×2）：out(dx,dy) ← in(w−1−dy, dx) → flat = [a1,b1,c1, a0,b0,c0]
        // （输入行自上而下变输出列自左而右）。
        let (ow, oh, out) = transpose_quarter(&src, 2, 3, false, 3);
        assert_eq!((ow, oh), (3, 2));
        let mut exp = Vec::new();
        for p in [&a1, &b1, &c1, &a0, &b0, &c0] {
            exp.extend_from_slice(p);
        }
        assert_eq!(out, exp, "270°CW 应 = 旋转核 270° 同语义");
        let (_, _, rot) = rotate_bgra_generic(&src, 2, 3, false, 270.0);
        assert_eq!(rot, exp, "旋转核 270° 应 == 转置 270°");
    }

    /// S2 T5a.2：`rotate_bgra_generic` 0° 逐字节恒等（双线性整数采样退化为原像素）。
    #[test]
    fn rotate_generic_zero_identity() {
        let w = 7u32;
        let h = 5u32;
        let src: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
        let (ow, oh, out) = rotate_bgra_generic(&src, w, h, false, 0.0);
        assert_eq!((ow, oh), (w, h));
        assert_eq!(out, src, "0° 旋转核应逐字节恒等");
        let (ow, oh, out) = rotate_bgra_angle(&src, w, h, false, 0.0);
        assert_eq!((ow, oh), (w, h));
        assert_eq!(out, src, "公开入口 0° 也应恒等（快道转置 0 步）");
    }

    /// S2 T5a.3：`rotate_bgra_generic` 90° 与 `transpose_quarter(1)` 逐字节一致（对**更大的**
    /// 非对称位图，覆盖 x≠y 的离散中心对齐）。
    #[test]
    fn rotate_generic_quarter_matches_transpose() {
        let (w, h) = (9u32, 13u32);
        let luma = false;
        let src: Vec<u8> = (0..w * h * 4).map(|i| (i * 17 % 233) as u8).collect();
        let (tw, th, t) = transpose_quarter(&src, w, h, luma, 1);
        let (rw, rh, r) = rotate_bgra_generic(&src, w, h, luma, 90.0);
        assert_eq!((tw, th), (h, w));
        assert_eq!((rw, rh), (tw, th));
        assert_eq!(r, t, "双线性旋转核 90° 应逐字节 == 零采样转置 90°CW（K215 双实现一致）");
        // 公开入口 90° 直接走快道 == 转置。
        let (pw, ph, p) = rotate_bgra_angle(&src, w, h, luma, 90.0);
        assert_eq!((pw, ph), (h, w));
        assert_eq!(p, t, "公开入口 90° 快道 == 转置 90°CW");
    }

    /// S2 T5a.4（luma 1BPP）：转置按 1BPP 单字节流动；90°CW flat（2×3）=
    /// `[5,3,1, 6,4,2]`（行自底向上当列）。
    #[test]
    fn transpose_luma_1bpp() {
        let src: Vec<u8> = vec![1, 2, 3, 4, 5, 6];
        let (ow, oh, out) = transpose_quarter(&src, 2, 3, true, 1);
        assert_eq!((ow, oh), (3, 2));
        assert_eq!(out, vec![5, 3, 1, 6, 4, 2], "luma 90°CW");
        let (ow, oh, rot) = rotate_bgra_generic(&src, 2, 3, true, 90.0);
        assert_eq!((ow, oh), (3, 2));
        assert_eq!(rot, vec![5, 3, 1, 6, 4, 2], "luma 旋转核 90° == 转置");
    }

    /// S2 T5a.5：`downsample_max` 保持纵横比 + 面积平均；`w ≤ max_w` 原样。
    #[test]
    fn downsample_keeps_aspect_and_averages() {
        // 全 255 位图 → 降采样后仍全 255（面积平均不改变纯色）。
        let w = 200u32;
        let h = 300u32;
        let src = vec![255u8; (w * h * 4) as usize];
        let (nw, nh, out) = downsample_max(&src, w, h, 4, 96);
        assert!(nw <= 96, "宽封顶 96，实得 {nw}");
        let expect_nh = ((h as u64 * nw as u64) / w as u64).max(1) as u32;
        assert_eq!(nh, expect_nh, "高按纵横比保持：{nh} vs {expect_nh}");
        assert!(out.iter().all(|&b| b == 255));
        // 原样短路
        let small = vec![7u8; 40 * 30 * 4];
        let (nw, nh, out) = downsample_max(&small, 40, 30, 4, 96);
        assert_eq!((nw, nh), (40, 30));
        assert_eq!(out, small);
    }

    /// S2 T5a.6：任意非整数步角度（45°）产出非空 AABB（尺寸 = ceil(跨度)+1），不 panic。
    #[test]
    fn rotate_non_quarter_angle_sane_bounds() {
        let (w, h) = (2u32, 3u32);
        let src = vec![9u8; (w * h * 4) as usize];
        let (ow, oh, out) = rotate_bgra_generic(&src, w, h, false, 45.0);
        // span_w = 1·|cos45| + 2·|sin45| ≈ 2.12 → ow = ceil(2.12)+1 = 4；span_h 同 → oh=4。
        assert_eq!((ow, oh), (4, 4));
        assert_eq!(out.len(), (4 * 4 * 4) as usize);
        assert!(out.iter().all(|&b| b == 9), "45° 纯色应仍纯色");
    }

    /// S2 K199 性能探针（不常跑，`#[ignore]`）：量「96px 宽 1 卡 1 帧 `rotate_bgra_generic`
    /// ms」（多轮中位）。release 跑：
    /// `cargo test -p pdf_core layout::rotate::rot_anim_frame_cost_96px_probe --release -- --ignored --nocapture`
    /// 用途：**>6ms/卡 → 默认置 `VUICK_GRID_ROT_STEPS=N` 量化兜底**（黄备降级门）。探针只
    /// 上报不 assert（阈值裁定归主 agent / 营运侧，防机器差异误红）。
    #[test]
    #[ignore]
    fn rot_anim_frame_cost_96px_probe() {
        // 96×136 A4 竖（≈网格 280px 缩略图降采样后的低位副本），BGRA。
        let (w, h) = (96u32, 136u32);
        let src: Vec<u8> = (0..(w * h * 4) as usize).map(|i| (i * 7 % 233) as u8).collect();
        let mut times = Vec::with_capacity(51);
        for _ in 0..51 {
            let t0 = std::time::Instant::now();
            // 45° 通用路径（连续动画非整数步最差角），模拟动画中间帧逐帧重建。
            let r = rotate_bgra_generic(&src, w, h, false, 45.0);
            times.push(t0.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(&r);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let med = times[times.len() / 2];
        eprintln!(
            "S2-ROT-PROBE 96px 1 card 1 frame: median={med:.4}ms min={:.4}ms max={:.4}ms",
            times[0],
            times[times.len() - 1]
        );
    }
}
