//! C# 数值核心的 AVX2 向量化端口（逐字节恒等 `DecodeTo`）。
//!
//! 分别镜像 `Sdcb.SimdCodecs.Jpeg` 的 `JpegIdct.Idct8x8V256`、
//! `JpegResample.*V256`、`JpegColor.YccRow*V256`（+ `PackSaturate`）。忠实于参照：
//! - IDCT：8 lane = 8 列（列 pass 一次算 8 列）/ 8 行（行 pass），lane 内 op 序与
//!   标量 `cs::idct_1d` 完全一致；两次 `Transpose` 还原行序。
//! - 颜色：8 lane = 8 像素，`g=(y+cb·KGb)+cr·KGr` 括号序在 lane 内保留；取整
//!   `trunc(v+0.5)` + 饱和 pack（= `ToByte` 的 min/max + trunc，偶像素层恒等）。
//! - 上采样：纯整数 u16/i16 逐元素，`T=3n+f`、`(v+8)>>4` 与标量逐位恒等。
//!
//! 硬纪律（K93）：所有内核 `#[target_feature(enable = "avx2")]`（禁 fma）；调用侧经
//! `avx2::avx2_enabled()` 门控后 unsafe 调用；AVX2 分支内不调用非 target_feature 的
//! 浮点共享代码，标量尾一律就地镜像成 AVX2 帧内联代码（整数助手如 `t_cs` 用
//! `#[inline(always)]`）。非 x86_64 编译期整模块空。

#![allow(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)]
// AVX2 IDCT/Resample/Color 内核逐寄存器传参，具名构参破坏字节恒等算术单源性 → 放行。
#![allow(clippy::too_many_arguments)]

use super::cs::{
    output_count, BIAS, C1, C2, C3, C5, C6, C7, IDCT4_A1, IDCT4_A2, IDCT4_A3, IDCT4_B1,
    IDCT4_B3, K4, KB, KGB, KGR, KR, R_H2, R_HV2, R_ONE_TO_ONE, R_V2,
};

#[cfg(target_arch = "x86_64")]
mod kernels {
    use super::*;
    use core::arch::x86_64::*;

    // ------------------------------------------------------------------
    // f32 1-D 变换 & 8×8 浮点转置（`JpegIdct.Idct1D(Vector256<f32>)` / `Transpose`）
    // ------------------------------------------------------------------

    /// `Idct1D(Vector256<float>)` 逐句镜像：每 lane 的 op 序 = `cs::idct_1d` 标量。
    /// `#[inline]`：返回 8×`__m256` 元组；非内联时 Win64 聚合返回经 sret 落栈
    /// （256B store+load 往返/次），必须内联进 `idct_from_rows_*` 调用方
    /// （stable 工具链禁 `#[inline(always)]` 配 `#[target_feature]`，用 `#[inline]` 提示）。
    #[inline]
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn idct_1d256(
        f0: __m256,
        f1: __m256,
        f2: __m256,
        f3: __m256,
        f4: __m256,
        f5: __m256,
        f6: __m256,
        f7: __m256,
    ) -> (__m256, __m256, __m256, __m256, __m256, __m256, __m256, __m256) {
        let k4 = _mm256_set1_ps(K4);
        let k2 = _mm256_set1_ps(C2);
        let k6 = _mm256_set1_ps(C6);
        let k1 = _mm256_set1_ps(C1);
        let k3 = _mm256_set1_ps(C3);
        let k5 = _mm256_set1_ps(C5);
        let k7 = _mm256_set1_ps(C7);
        let a0 = _mm256_mul_ps(_mm256_add_ps(f0, f4), k4);
        let a1 = _mm256_mul_ps(_mm256_sub_ps(f0, f4), k4);
        let b0 = _mm256_add_ps(_mm256_mul_ps(f2, k2), _mm256_mul_ps(f6, k6));
        let b1 = _mm256_sub_ps(_mm256_mul_ps(f2, k6), _mm256_mul_ps(f6, k2));
        let e0 = _mm256_add_ps(a0, b0);
        let e1 = _mm256_add_ps(a1, b1);
        let e2 = _mm256_sub_ps(a1, b1);
        let e3 = _mm256_sub_ps(a0, b0);
        let o0 = _mm256_add_ps(
            _mm256_add_ps(_mm256_add_ps(_mm256_mul_ps(f1, k1), _mm256_mul_ps(f3, k3)),
                _mm256_mul_ps(f5, k5)),
            _mm256_mul_ps(f7, k7),
        );
        let o1 = _mm256_sub_ps(
            _mm256_sub_ps(_mm256_sub_ps(_mm256_mul_ps(f1, k3), _mm256_mul_ps(f3, k7)),
                _mm256_mul_ps(f5, k1)),
            _mm256_mul_ps(f7, k5),
        );
        let o2 = _mm256_add_ps(
            _mm256_add_ps(_mm256_sub_ps(_mm256_mul_ps(f1, k5), _mm256_mul_ps(f3, k1)),
                _mm256_mul_ps(f5, k7)),
            _mm256_mul_ps(f7, k3),
        );
        let o3 = _mm256_sub_ps(
            _mm256_add_ps(
                _mm256_sub_ps(_mm256_mul_ps(f1, k7), _mm256_mul_ps(f3, k5)),
                _mm256_mul_ps(f5, k3),
            ),
            _mm256_mul_ps(f7, k1),
        );
        let s0 = _mm256_add_ps(e0, o0);
        let s1 = _mm256_add_ps(e1, o1);
        let s2 = _mm256_add_ps(e2, o2);
        let s3 = _mm256_add_ps(e3, o3);
        let s4 = _mm256_sub_ps(e3, o3);
        let s5 = _mm256_sub_ps(e2, o2);
        let s6 = _mm256_sub_ps(e1, o1);
        let s7 = _mm256_sub_ps(e0, o0);
        (s0, s1, s2, s3, s4, s5, s6, s7)
    }

    /// 8×8 f32 转置（`JpegIdct.Transpose` Vector256 分支逐句镜像）。
    /// `#[inline]`：随 `idct_from_rows_*` 内联为纯寄存器 shuffle，无调用/栈框。
    #[inline]
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn transpose_ps(
        r0: &mut __m256,
        r1: &mut __m256,
        r2: &mut __m256,
        r3: &mut __m256,
        r4: &mut __m256,
        r5: &mut __m256,
        r6: &mut __m256,
        r7: &mut __m256,
    ) {
        let t0 = _mm256_unpacklo_ps(*r0, *r1);
        let t1 = _mm256_unpackhi_ps(*r0, *r1);
        let t2 = _mm256_unpacklo_ps(*r2, *r3);
        let t3 = _mm256_unpackhi_ps(*r2, *r3);
        let t4 = _mm256_unpacklo_ps(*r4, *r5);
        let t5 = _mm256_unpackhi_ps(*r4, *r5);
        let t6 = _mm256_unpacklo_ps(*r6, *r7);
        let t7 = _mm256_unpackhi_ps(*r6, *r7);
        let u0 = _mm256_shuffle_ps(t0, t2, 0x44);
        let u1 = _mm256_shuffle_ps(t0, t2, 0xEE);
        let u2 = _mm256_shuffle_ps(t1, t3, 0x44);
        let u3 = _mm256_shuffle_ps(t1, t3, 0xEE);
        let u4 = _mm256_shuffle_ps(t4, t6, 0x44);
        let u5 = _mm256_shuffle_ps(t4, t6, 0xEE);
        let u6 = _mm256_shuffle_ps(t5, t7, 0x44);
        let u7 = _mm256_shuffle_ps(t5, t7, 0xEE);
        *r0 = _mm256_permute2f128_ps(u0, u4, 0x20);
        *r1 = _mm256_permute2f128_ps(u1, u5, 0x20);
        *r2 = _mm256_permute2f128_ps(u2, u6, 0x20);
        *r3 = _mm256_permute2f128_ps(u3, u7, 0x20);
        *r4 = _mm256_permute2f128_ps(u0, u4, 0x31);
        *r5 = _mm256_permute2f128_ps(u1, u5, 0x31);
        *r6 = _mm256_permute2f128_ps(u2, u6, 0x31);
        *r7 = _mm256_permute2f128_ps(u3, u7, 0x31);
    }

    /// 装载 8 个 i16（自然序一行）→ 8 个 f32（`JpegIdct.LoadRow256`）。
    #[target_feature(enable = "avx2")]
    unsafe fn load_row_f32(p: *const i16, row: usize) -> __m256 {
        let p = p.add(row * 8) as *const __m128i;
        let v = _mm256_cvtepi16_epi32(_mm_loadu_si128(p));
        _mm256_cvtepi32_ps(v)
    }

    /// 从 16 个已反量化 i16（自然序两行：lane 内 low=行 r、high=行 r+1）取一行 → 8 个 f32。
    /// 转换与 `load_row_f32` 逐位同构（cvtepi16_epi32 → cvtepi32_ps，无取整/饱和），供
    /// fused「反量化 ∘ IDCT」内核直接装载而无需经 128B 内存往返。
    /// `#[inline]`：被 fused 内核内联，避免 8 个 f32 行经函数边界落入栈（Win64 只
    /// 传 4 个向量寄存器参数——非内联调用会把这 128B 往返原样带回）。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn dequant_row_f32(v: __m256i, hi: bool) -> __m256 {
        let lo = if hi {
            _mm256_extracti128_si256::<1>(v)
        } else {
            _mm256_extracti128_si256::<0>(v)
        };
        let i32v = _mm256_cvtepi16_epi32(lo);
        _mm256_cvtepi32_ps(i32v)
    }

    /// 8 行 f32 → 输出字节平面（列 pass → 行 pass → 折叠转置装配）的**内联宏**。
    ///
    /// 历史教训：写成 `idct_from_rows_*` 独立 `#[inline]` 函数时，8 个 `__m256` 行参数
    /// 超过 Win64 向量参数寄存器上限（仅 4 个）→ LLVM 每块 256B store+load 往返 + 一次
    /// 调用/栈框；`#[inline(always)]` 配 `#[target_feature]` 是 E0658 硬错（rustc 1.96），
    /// 无法强制内联。改经宏展开进各入口核（`idct8x8_avx2`/`idct8x8_sparse_avx2`/
    /// `dequant_idct8x8_*_avx2`），行值全程驻寄存器——逐字节恒等（算术不动，只换
    /// 数据落点），删每块固定 ~30 条搬运 + 512B 栈流量。
    macro_rules! idct_body {
        ($f0:expr, $f1:expr, $f2:expr, $f3:expr, $f4:expr, $f5:expr, $f6:expr, $f7:expr,
         $half_rows:expr, $half_cols:expr, $out:expr, $offset:expr, $stride:expr) => {{
            // 列 pass（lane j = 列 j）；half_rows → 半 pass
            let (mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7) = if $half_rows {
                idct_1d_half256($f0, $f1, $f2, $f3)
            } else {
                idct_1d256($f0, $f1, $f2, $f3, $f4, $f5, $f6, $f7)
            };
            transpose_ps(&mut r0, &mut r1, &mut r2, &mut r3, &mut r4, &mut r5, &mut r6, &mut r7);
            // 行 pass（lane j = 行 j）→ 输出即 M2 各列（c_k = 第 k 列），无第二次全转置。
            let (c0, c1, c2, c3, c4, c5, c6, c7) = if $half_cols {
                idct_1d_half256(r0, r1, r2, r3)
            } else {
                idct_1d256(r0, r1, r2, r3, r4, r5, r6, r7)
            };
            write_rows_from_columns_avx2(c0, c1, c2, c3, c4, c5, c6, c7, $out, $offset, $stride);
        }};
    }

    /// 完整 8×8 IDCT（`JpegIdct.Idct8x8V256`；无 half/sparse 化简，与 `cs::idct8x8` 全量一致）。
    ///
    /// P-B1：pass2 输出是 8 个「列向量」（c_k = M2 第 k 列），旧实现先一次 8×8 f32 全转置
    /// 再逐行 pack；本实现把这次转置**折叠进 pack 的字节装配**（vshufb + vperm2i128 +
    /// vpor），逐字节恒等但省掉一整段 ~32-48 条纯 shuffle。算术/取整与
    /// `cs::idct_1d` / `to_sample` 一字不差，只是「数据在哪/怎么搬」换了。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn idct8x8_avx2(data: &[i16; 64], out: &mut [u8], offset: usize, stride: usize) {
        let d = data.as_ptr();
        let f0 = load_row_f32(d, 0);
        let f1 = load_row_f32(d, 1);
        let f2 = load_row_f32(d, 2);
        let f3 = load_row_f32(d, 3);
        let f4 = load_row_f32(d, 4);
        let f5 = load_row_f32(d, 5);
        let f6 = load_row_f32(d, 6);
        let f7 = load_row_f32(d, 7);
        idct_body!(f0, f1, f2, f3, f4, f5, f6, f7, false, false, out, offset, stride);
    }

    /// dormancy（K24）：IDCT 公共尾部旧独立函数（`#[inline]` 提示下 LLVM 仍不内联，8 向量
    /// 参数按 Win64 落栈 = 每块 256B store+load + 调用/栈框）。已由 ``idct_body!`` 宏在
    /// 各入口核内联接管，无调用方；保留作参考与单测对照，勿再引回热路径。
    /// IDCT 公共尾部：8 行 f32 → 输出字节平面（列 pass → 行 pass → 折叠转置装配）。
    /// 与旧 `idct8x8_avx2` 从「列 pass」起的逐条指令一致；f0..f7 的来源（`load_row_f32`
    /// 或 fused 反量化后的 `dequant_row_f32`）不影响逐字节结果。
    /// `#[inline]`：8 个 `__m256` 行参数若非内联会按 Win64 约定只传 4 个向量寄存器、
    /// 其余落栈（重新引入旧「128B store+load」往返 + 一次调用/栈框），故加提示内联进调用方。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn idct_from_rows_avx2(
        f0: __m256,
        f1: __m256,
        f2: __m256,
        f3: __m256,
        f4: __m256,
        f5: __m256,
        f6: __m256,
        f7: __m256,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        // 列 pass（lane j = 列 j）
        let (mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7) =
            idct_1d256(f0, f1, f2, f3, f4, f5, f6, f7);
        transpose_ps(&mut r0, &mut r1, &mut r2, &mut r3, &mut r4, &mut r5, &mut r6, &mut r7);
        // 行 pass（lane j = 行 j）→ 输出即 M2 各列（c_k = 第 k 列），无第二次全转置。
        let (c0, c1, c2, c3, c4, c5, c6, c7) =
            idct_1d256(r0, r1, r2, r3, r4, r5, r6, r7);

        write_rows_from_columns_avx2(c0, c1, c2, c3, c4, c5, c6, c7, out, offset, stride);
    }

    /// 8 个「列向量」c_k（= 最终输出第 k 列，8 lane = 8 行）→ 逐行写 8×8 字节块：
    /// trunc(s + 128.5) + 饱和 pack = `ToSample` 的 trunc + clamp[0,255]
    /// （packssdw→packuswb 同款论证）；转置折叠进字节装配（P-B1）。全量/稀疏
    /// IDCT 共用尾部。
    /// `#[inline]`（评审 NIT2）：8 个 `__m256` 值参数超过 Win64 向量参数寄存器
    /// 上限（仅 4 个），非内联时 c4..c7 落栈 = 每块 128B store+load 往返，影响含 dense
    /// 的所有 IDCT 路径；必须内联进 `idct_from_rows_*`。
    #[inline]
    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "avx2")]
    unsafe fn write_rows_from_columns_avx2(
        c0: __m256,
        c1: __m256,
        c2: __m256,
        c3: __m256,
        c4: __m256,
        c5: __m256,
        c6: __m256,
        c7: __m256,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let bias = _mm256_set1_ps(BIAS);
        let i0 = _mm256_cvttps_epi32(_mm256_add_ps(c0, bias));
        let i1 = _mm256_cvttps_epi32(_mm256_add_ps(c1, bias));
        let i2 = _mm256_cvttps_epi32(_mm256_add_ps(c2, bias));
        let i3 = _mm256_cvttps_epi32(_mm256_add_ps(c3, bias));
        let i4 = _mm256_cvttps_epi32(_mm256_add_ps(c4, bias));
        let i5 = _mm256_cvttps_epi32(_mm256_add_ps(c5, bias));
        let i6 = _mm256_cvttps_epi32(_mm256_add_ps(c6, bias));
        let i7 = _mm256_cvttps_epi32(_mm256_add_ps(c7, bias));
        let (b0123, b4567) = pack_column_rows_to_bytes(i0, i1, i2, i3, i4, i5, i6, i7);

        let dst = out.as_mut_ptr().add(offset);
        let l0 = _mm256_extracti128_si256::<0>(b0123);
        let l1 = _mm256_extracti128_si256::<1>(b0123);
        let l2 = _mm256_extracti128_si256::<0>(b4567);
        let l3 = _mm256_extracti128_si256::<1>(b4567);
        let rows = [
            _mm_cvtsi128_si64(l0) as u64,
            _mm_extract_epi64::<1>(l0) as u64,
            _mm_cvtsi128_si64(l1) as u64,
            _mm_extract_epi64::<1>(l1) as u64,
            _mm_cvtsi128_si64(l2) as u64,
            _mm_extract_epi64::<1>(l2) as u64,
            _mm_cvtsi128_si64(l3) as u64,
            _mm_extract_epi64::<1>(l3) as u64,
        ];
        for (r, &v) in rows.iter().enumerate() {
            core::ptr::write_unaligned(dst.add(r * stride) as *mut u64, v);
        }
    }

    /// `JpegIdct.Idct1DHalf(Vector256<float>)` 逐句镜像：f4..f7 恒 +0 时与
    /// `idct_1d256` 逐位恒等（C# 426-431 论证），删 f4..f7 各项的半 pass。
    /// `#[inline]`：返回 8×`__m256` 元组，非内联沿 sret 落栈（同 `idct_1d256`）。
    #[inline]
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn idct_1d_half256(
        f0: __m256,
        f1: __m256,
        f2: __m256,
        f3: __m256,
    ) -> (__m256, __m256, __m256, __m256, __m256, __m256, __m256, __m256) {
        let k4 = _mm256_set1_ps(K4);
        let k2 = _mm256_set1_ps(C2);
        let k6 = _mm256_set1_ps(C6);
        let k1 = _mm256_set1_ps(C1);
        let k3 = _mm256_set1_ps(C3);
        let k5 = _mm256_set1_ps(C5);
        let k7 = _mm256_set1_ps(C7);
        let a0 = _mm256_mul_ps(f0, k4);
        let b0 = _mm256_mul_ps(f2, k2);
        let b1 = _mm256_mul_ps(f2, k6);
        let e0 = _mm256_add_ps(a0, b0);
        let e1 = _mm256_add_ps(a0, b1);
        let e2 = _mm256_sub_ps(a0, b1);
        let e3 = _mm256_sub_ps(a0, b0);
        let o0 = _mm256_add_ps(_mm256_mul_ps(f1, k1), _mm256_mul_ps(f3, k3));
        let o1 = _mm256_sub_ps(_mm256_mul_ps(f1, k3), _mm256_mul_ps(f3, k7));
        let o2 = _mm256_sub_ps(_mm256_mul_ps(f1, k5), _mm256_mul_ps(f3, k1));
        let o3 = _mm256_sub_ps(_mm256_mul_ps(f1, k7), _mm256_mul_ps(f3, k5));
        let s0 = _mm256_add_ps(e0, o0);
        let s1 = _mm256_add_ps(e1, o1);
        let s2 = _mm256_add_ps(e2, o2);
        let s3 = _mm256_add_ps(e3, o3);
        let s4 = _mm256_sub_ps(e3, o3);
        let s5 = _mm256_sub_ps(e2, o2);
        let s6 = _mm256_sub_ps(e1, o1);
        let s7 = _mm256_sub_ps(e0, o0);
        (s0, s1, s2, s3, s4, s5, s6, s7)
    }

    /// dormancy（K24）：稀疏 IDCT 公共体旧独立函数（`#[inline]` 提示下 LLVM 仍不内联，
    /// 8 行参数 + 8 列输出按 Win64 双双落栈 = 每块 256B 往返 + 调用/栈框）。已由
    /// ``idct_body!`` 宏在稀疏/融合入口核内联接管，无调用方；保留作参考，勿再引回热路径。
    /// 稀疏 IDCT 公共体（`JpegIdct.TransformV256Rows` 镜像）：`half_rows` → 列 pass 半
    /// （f4..f7 视为 +0），`half_cols` → 行 pass 半；转置 + 输出尾部与全量共用。
    /// `#[inline]`：8 行参数 + 8 列输出，非内联按 Win64 双双落栈（sret/栈参），
    /// 尽量内联进 4 个稀疏/融合入口核。
    #[inline]
    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "avx2")]
    unsafe fn idct_from_rows_sparse_avx2(
        f0: __m256,
        f1: __m256,
        f2: __m256,
        f3: __m256,
        f4: __m256,
        f5: __m256,
        f6: __m256,
        f7: __m256,
        half_rows: bool,
        half_cols: bool,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let (mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7) = if half_rows {
            idct_1d_half256(f0, f1, f2, f3)
        } else {
            idct_1d256(f0, f1, f2, f3, f4, f5, f6, f7)
        };
        transpose_ps(&mut r0, &mut r1, &mut r2, &mut r3, &mut r4, &mut r5, &mut r6, &mut r7);
        let (c0, c1, c2, c3, c4, c5, c6, c7) = if half_cols {
            idct_1d_half256(r0, r1, r2, r3)
        } else {
            idct_1d256(r0, r1, r2, r3, r4, r5, r6, r7)
        };
        write_rows_from_columns_avx2(c0, c1, c2, c3, c4, c5, c6, c7, out, offset, stride);
    }

    /// 非融合稀疏 IDCT：`half_rows` → 只装载行 0-3（f4..f7 置 +0）；`half_cols` →
    /// 行 pass 半。对满足 sparsity 约束的输入与 `idct8x8_avx2` 逐位恒等（C# 93 论证）。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn idct8x8_sparse_avx2(
        data: &[i16; 64],
        half_rows: bool,
        half_cols: bool,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let d = data.as_ptr();
        let z = _mm256_setzero_ps();
        let (f0, f1, f2, f3, f4, f5, f6, f7) = if half_rows {
            (
                load_row_f32(d, 0),
                load_row_f32(d, 1),
                load_row_f32(d, 2),
                load_row_f32(d, 3),
                z,
                z,
                z,
                z,
            )
        } else {
            (
                load_row_f32(d, 0),
                load_row_f32(d, 1),
                load_row_f32(d, 2),
                load_row_f32(d, 3),
                load_row_f32(d, 4),
                load_row_f32(d, 5),
                load_row_f32(d, 6),
                load_row_f32(d, 7),
            )
        };
        idct_body!(f0, f1, f2, f3, f4, f5, f6, f7, half_rows, half_cols, out, offset, stride);
    }

    /// 反量化 ∘ 稀疏 IDCT 融合内核（S4）：mullo 得 4×`__m256i` i16 lane 后直喂
    /// `dequant_row_f32`；`half_rows` → 仅取行 0-3（行 4-7 mullo(0,q)≡0 与变换全跳过），
    /// `half_cols` → 行 pass 半。字节恒等 = `dequant_block` ∘ `cs::idct8x8_sparse_scalar`
    /// （dequant 每元素恒等 + 稀疏 IDCT ≡ 全量，见 cs 论证）。
    /// SAFETY: `coeff`/`qt16` 指向 64 i16 有效内存；`out.add(offset)` 起按 `(offset, stride)`
    /// 可写 8×8 字节；CPU 已由 `avx2_enabled()` 门控 AVX2。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn dequant_idct8x8_sparse_avx2(
        coeff: *const i16,
        qt16: *const i16,
        half_rows: bool,
        half_cols: bool,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let c0 = _mm256_loadu_si256(coeff.add(0) as *const __m256i);
        let c1 = _mm256_loadu_si256(coeff.add(16) as *const __m256i);
        let c2 = _mm256_loadu_si256(coeff.add(32) as *const __m256i);
        let c3 = _mm256_loadu_si256(coeff.add(48) as *const __m256i);
        let q0 = _mm256_loadu_si256(qt16.add(0) as *const __m256i);
        let q1 = _mm256_loadu_si256(qt16.add(16) as *const __m256i);
        let q2 = _mm256_loadu_si256(qt16.add(32) as *const __m256i);
        let q3 = _mm256_loadu_si256(qt16.add(48) as *const __m256i);
        // 反量化：mullo_epi16 = 每 16 位乘积的低 16 位（`(short)(coeff×q)` 截断 wrap）。
        let p0 = _mm256_mullo_epi16(c0, q0);
        let p1 = _mm256_mullo_epi16(c1, q1);
        let p2 = _mm256_mullo_epi16(c2, q2);
        let p3 = _mm256_mullo_epi16(c3, q3);
        let z = _mm256_setzero_ps();
        // 每 lane 16 i16 = 自然序两行（low=行 2t、high=行 2t+1）。half_rows → 只需行 0-3。
        let (f0, f1, f2, f3, f4, f5, f6, f7) = if half_rows {
            (
                dequant_row_f32(p0, false),
                dequant_row_f32(p0, true),
                dequant_row_f32(p1, false),
                dequant_row_f32(p1, true),
                z,
                z,
                z,
                z,
            )
        } else {
            (
                dequant_row_f32(p0, false),
                dequant_row_f32(p0, true),
                dequant_row_f32(p1, false),
                dequant_row_f32(p1, true),
                dequant_row_f32(p2, false),
                dequant_row_f32(p2, true),
                dequant_row_f32(p3, false),
                dequant_row_f32(p3, true),
            )
        };
        idct_body!(f0, f1, f2, f3, f4, f5, f6, f7, half_rows, half_cols, out, offset, stride);
    }

    /// 反量化 ∘ IDCT 融合内核（候选 B）：mullo 得 4×`__m256i` i16 lane 后直喂
    /// `dequant_row_f32`，删掉旧「128B store → tmp → 128B load」往返 + 每块函数调用/栈框。
    /// 逐字节恒等 = `dequant_block`（mullo 低 16 位截断 wrap）∘ `cs::idct8x8`。
    /// 调用方必须先经 `avx2::avx2_enabled()` 门控 CPU；`coeff`/`qt16` 均 64 i16 natural-order。
    ///
    /// SAFETY: `coeff`/`qt16` 指向 64 i16 有效内存；`out.add(offset)` 起按 `(offset, stride)`
    /// 可写 8×8 字节；CPU 已由 `avx2_enabled()` 门控 AVX2。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn dequant_idct8x8_avx2(
        coeff: *const i16,
        qt16: *const i16,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let c0 = _mm256_loadu_si256(coeff.add(0) as *const __m256i);
        let c1 = _mm256_loadu_si256(coeff.add(16) as *const __m256i);
        let c2 = _mm256_loadu_si256(coeff.add(32) as *const __m256i);
        let c3 = _mm256_loadu_si256(coeff.add(48) as *const __m256i);
        let q0 = _mm256_loadu_si256(qt16.add(0) as *const __m256i);
        let q1 = _mm256_loadu_si256(qt16.add(16) as *const __m256i);
        let q2 = _mm256_loadu_si256(qt16.add(32) as *const __m256i);
        let q3 = _mm256_loadu_si256(qt16.add(48) as *const __m256i);
        // 反量化：mullo_epi16 = 每 16 位乘积的低 16 位（`(short)(coeff×q)` 截断 wrap）。
        let p0 = _mm256_mullo_epi16(c0, q0);
        let p1 = _mm256_mullo_epi16(c1, q1);
        let p2 = _mm256_mullo_epi16(c2, q2);
        let p3 = _mm256_mullo_epi16(c3, q3);
        // 直喂 f32 IDCT：每 lane 16 i16 = 自然序两行（low=行 2t、high=行 2t+1）。
        let f0 = dequant_row_f32(p0, false);
        let f1 = dequant_row_f32(p0, true);
        let f2 = dequant_row_f32(p1, false);
        let f3 = dequant_row_f32(p1, true);
        let f4 = dequant_row_f32(p2, false);
        let f5 = dequant_row_f32(p2, true);
        let f6 = dequant_row_f32(p3, false);
        let f7 = dequant_row_f32(p3, true);
        idct_body!(f0, f1, f2, f3, f4, f5, f6, f7, false, false, out, offset, stride);
    }

    /// P-B1 输出装配：8 个「列向量」i32（I_k = M2 第 k 列的取整样本）→ 两段行主序
    /// 字节（b0123 = 行 0-3，b4567 = 行 4-7）。转置折叠进 pack（vshufb + vperm2i128 +
    /// vpor），逐字节恒等、无算术。
    /// `#[inline]`：8 个 `__m256i` 值参数超出 Win64 向量参数寄存器上限，非内联
    /// 即 c4..c7 落栈（128B store+load/块）；由 `write_rows_from_columns_avx2` 内联调用。
    ///
    /// 布局（packus_epi16 = [a.low, b.low, a.high, b.high]）：
    /// q0 = [行0-3 的 c0..c3 | 行4-7 的 c0..c3]，q1 = 同换 c4..c7。
    /// 先 per-lane vshufb 把每 lane 的 4 列重排成「每行 4 字节连续」（m_rows），
    /// 再 vperm2i128 各自复制（l0→l0/l1、l1→l0/l1），最后 mG/mH 抹选 + or 拼出各行 8 字节。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn pack_column_rows_to_bytes(
        i0: __m256i,
        i1: __m256i,
        i2: __m256i,
        i3: __m256i,
        i4: __m256i,
        i5: __m256i,
        i6: __m256i,
        i7: __m256i,
    ) -> (__m256i, __m256i) {
        let p01 = _mm256_packs_epi32(i0, i1);
        let p23 = _mm256_packs_epi32(i2, i3);
        let p45 = _mm256_packs_epi32(i4, i5);
        let p67 = _mm256_packs_epi32(i6, i7);
        let q0 = _mm256_packus_epi16(p01, p23); // lane0: 行0-3×c0..c3；lane1: 行4-7×c0..c3
        let q1 = _mm256_packus_epi16(p45, p67); // lane0: 行0-3×c4..c7；lane1: 行4-7×c4..c7
        // per-lane 内把「4 列 × 行」重排成「每行 4B 连续」：m_rows = [c0r, c1r, c2r, c3r] 逐行。
        let m_rows = _mm256_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15, 0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
        let a0 = _mm256_shuffle_epi8(q0, m_rows); // lane0: 行0-3 c0-3；lane1: 行4-7 c0-3
        let a1 = _mm256_shuffle_epi8(q1, m_rows); // lane0: 行0-3 c4-7；lane1: 行4-7 c4-7
        // 行半段复制：a0_lo = [行0-3 c0-3 | 行0-3 c0-3]，a0_hi = [行4-7 c0-3 | 行4-7 c0-3]（a1 同）。
        let a0_lo = _mm256_permute2f128_si256(a0, a0, 0x00);
        let a1_lo = _mm256_permute2f128_si256(a1, a1, 0x00);
        let a0_hi = _mm256_permute2f128_si256(a0, a0, 0x11);
        let a1_hi = _mm256_permute2f128_si256(a1, a1, 0x11);
        // mG：取 c0-3 逐行 4B（lane0 用 0/4 索引行0-1、lane1 用 8/12 索引行2-3）；
        // mH：取 c4-7（同构，插到 4B 间隙）。
        let mg = _mm256_setr_epi8(
            0, 1, 2, 3, -1, -1, -1, -1, 4, 5, 6, 7, -1, -1, -1, -1, 8, 9, 10, 11, -1, -1,
            -1, -1, 12, 13, 14, 15, -1, -1, -1, -1,
        );
        let mh = _mm256_setr_epi8(
            -1, -1, -1, -1, 0, 1, 2, 3, -1, -1, -1, -1, 4, 5, 6, 7, -1, -1, -1, -1, 8, 9, 10,
            11, -1, -1, -1, -1, 12, 13, 14, 15,
        );
        let b0123 = _mm256_or_si256(
            _mm256_shuffle_epi8(a0_lo, mg),
            _mm256_shuffle_epi8(a1_lo, mh),
        );
        let b4567 = _mm256_or_si256(
            _mm256_shuffle_epi8(a0_hi, mg),
            _mm256_shuffle_epi8(a1_hi, mh),
        );
        (b0123, b4567)
    }

    // ------------------------------------------------------------------
    // 4×4 半带 DCT 缩放 IDCT（den=2 展示档；`cs::idct4x4` AVX2 端口）
    // ------------------------------------------------------------------

    /// 4 个 i16（natural-order 一行的前 4 个系数）→ 4 个 f32（lane j = 列 j）。
    #[target_feature(enable = "avx2")]
    unsafe fn load4_i16_f32(p: *const i16, row: usize) -> __m128 {
        let p = p.add(row * 8) as *const __m128i;
        let v = _mm_cvtepi16_epi32(_mm_loadl_epi64(p));
        _mm_cvtepi32_ps(v)
    }

    /// `idct4_1d`（`cs.rs`）逐句镜像：每 lane 的 op 序 = 标量的左结合链
    /// `((a0 + f1·A) + f2·B) + f3·C`（含同构减法），**禁 FMA/重结合**（K122）。
    /// `#[inline]`：4×`__m128` 元组返回，非内联沿 sret 落栈（同 `idct_1d256`）。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn idct4_1d_ps(
        f0: __m128,
        f1: __m128,
        f2: __m128,
        f3: __m128,
    ) -> (__m128, __m128, __m128, __m128) {
        let k4 = _mm_set1_ps(K4);
        let ka1 = _mm_set1_ps(IDCT4_A1);
        let kb1 = _mm_set1_ps(IDCT4_B1);
        let ka2 = _mm_set1_ps(IDCT4_A2);
        let ka3 = _mm_set1_ps(IDCT4_A3);
        let kb3 = _mm_set1_ps(IDCT4_B3);
        let a0 = _mm_mul_ps(f0, k4);
        let m1a1 = _mm_mul_ps(f1, ka1);
        let m1b1 = _mm_mul_ps(f1, kb1);
        let m2a2 = _mm_mul_ps(f2, ka2);
        let m3a3 = _mm_mul_ps(f3, ka3);
        let m3b3 = _mm_mul_ps(f3, kb3);
        let s0 = _mm_add_ps(_mm_add_ps(_mm_add_ps(a0, m1a1), m2a2), m3b3);
        let s1 = _mm_sub_ps(_mm_sub_ps(_mm_add_ps(a0, m1b1), m2a2), m3a3);
        let s2 = _mm_add_ps(_mm_sub_ps(_mm_sub_ps(a0, m1b1), m2a2), m3a3);
        let s3 = _mm_sub_ps(_mm_add_ps(_mm_sub_ps(a0, m1a1), m2a2), m3b3);
        (s0, s1, s2, s3)
    }

    /// 4×4 f32 转置（rows → cols；`transpose_ps` 的 128-bit 版，逐句镜像 C# Transpose）。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn transpose4_ps(r0: &mut __m128, r1: &mut __m128, r2: &mut __m128, r3: &mut __m128) {
        let t0 = _mm_unpacklo_ps(*r0, *r1);
        let t1 = _mm_unpackhi_ps(*r0, *r1);
        let t2 = _mm_unpacklo_ps(*r2, *r3);
        let t3 = _mm_unpackhi_ps(*r2, *r3);
        *r0 = _mm_shuffle_ps(t0, t2, 0x44);
        *r1 = _mm_shuffle_ps(t0, t2, 0xEE);
        *r2 = _mm_shuffle_ps(t1, t3, 0x44);
        *r3 = _mm_shuffle_ps(t1, t3, 0xEE);
    }

    /// 4 个「列向量」c_n（n = 输出第 n 列，4 lane = 4 行）→ 逐行写 4×4 字节块：
    /// trunc(s + BIAS) + 饱和 pack（packssdw→packuswb = `to_sample` 的 trunc+clamp[0,255]，
    /// 与 `write_rows_from_columns_avx2` 同款论证）。列主 → 行主经一次 vshufb，行按
    /// `(offset, stride)` 以 u32 写（未对齐安全，末字节不超过调用侧 B 契约界）。
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn write_rows4_avx2(
        c0: __m128,
        c1: __m128,
        c2: __m128,
        c3: __m128,
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let bias = _mm_set1_ps(BIAS);
        let i0 = _mm_cvttps_epi32(_mm_add_ps(c0, bias));
        let i1 = _mm_cvttps_epi32(_mm_add_ps(c1, bias));
        let i2 = _mm_cvttps_epi32(_mm_add_ps(c2, bias));
        let i3 = _mm_cvttps_epi32(_mm_add_ps(c3, bias));
        // 列主字节：b = [c0r0.c0r1,c0r2,c0r3 | c1… | c2… | c3…]（packssdw→packuswb 饱和 clamp[0,255]）
        let p01 = _mm_packs_epi32(i0, i1);
        let p23 = _mm_packs_epi32(i2, i3);
        let col_major = _mm_packus_epi16(p01, p23);
        // 列主 → 行主：行 m = [col0[m], col1[m], col2[m], col3[m]]
        let m_rows = _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
        let rows = _mm_shuffle_epi8(col_major, m_rows);
        let dst = out.as_mut_ptr().add(offset);
        core::ptr::write_unaligned(dst as *mut u32, _mm_extract_epi32::<0>(rows) as u32);
        core::ptr::write_unaligned(dst.add(stride) as *mut u32, _mm_extract_epi32::<1>(rows) as u32);
        core::ptr::write_unaligned(dst.add(2 * stride) as *mut u32, _mm_extract_epi32::<2>(rows) as u32);
        core::ptr::write_unaligned(dst.add(3 * stride) as *mut u32, _mm_extract_epi32::<3>(rows) as u32);
    }

    /// 4×4 半带 IDCT（`cs::idct4x4` AVX2 端口）。列 pass（4 lane = 4 列，左上 4×4 系数
    /// 区）→ 转置（r_k = t 的 k 行 → 转成行 pass 所需行序）→ 行 pass（lane = 行）→
    /// 写 4×4 字节块。算术/取整与 `cs::idct4_1d` / `to_sample` 一字不差（禁 FMA、
    /// 左结合链镜像，K122）。调用侧必须 `avx2_enabled()` 门控。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn idct4x4_avx2(
        data: &[i16; 64],
        out: &mut [u8],
        offset: usize,
        stride: usize,
    ) {
        let d = data.as_ptr();
        let f0 = load4_i16_f32(d, 0);
        let f1 = load4_i16_f32(d, 1);
        let f2 = load4_i16_f32(d, 2);
        let f3 = load4_i16_f32(d, 3);
        // 列 pass（lane j = 列 j）→ r_k[lane j] = 标量 t[k*4+j]（t 的 k 行）
        let (mut r0, mut r1, mut r2, mut r3) = idct4_1d_ps(f0, f1, f2, f3);
        transpose4_ps(&mut r0, &mut r1, &mut r2, &mut r3);
        // 行 pass（lane j = 行 j）→ c_n[lane j] = 输出 (行 j, 列 n) = 第 n 列
        let (c0, c1, c2, c3) = idct4_1d_ps(r0, r1, r2, r3);
        write_rows4_avx2(c0, c1, c2, c3, out, offset, stride);
    }

    // ------------------------------------------------------------------
    // 16× 整数色度上采样（`JpegResample.*V256` + 标量尾；纯整数无取整）
    // ------------------------------------------------------------------

    /// `T(i) = 3·near[i] + far[i]`（与 `cs::t` 同义，AVX2 帧内就地镜像）。
    #[inline(always)]
    fn t_cs(plane: &[u8], near: usize, far: usize, i: usize) -> i32 {
        3 * i32::from(plane[near + i]) + i32::from(plane[far + i])
    }

    /// 16 个 u8 → 16 个 u16（零扩展；`JpegResample.Load16`）。
    #[target_feature(enable = "avx2")]
    unsafe fn load16_u8_epi16(p: *const u8) -> __m256i {
        _mm256_cvtepu8_epi16(_mm_loadu_si128(p as *const __m128i))
    }

    /// 按 `kind` 走对应向量核 + 标量尾，整行写满 `dst`（`JpegResample.Row16` 等义）。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn row16_avx2(
        kind: u8,
        dst: &mut [u16],
        plane: &[u8],
        in_near: usize,
        in_far: usize,
        w: usize,
        hs: usize,
    ) {
        let dst_p = dst.as_mut_ptr();
        let three = _mm256_set1_epi16(3);
        match kind {
            R_ONE_TO_ONE => {
                let near = plane.as_ptr().add(in_near);
                let mut i = 0usize;
                while i + 16 <= w {
                    let v = _mm256_slli_epi16(load16_u8_epi16(near.add(i)), 4);
                    _mm256_storeu_si256(dst_p.add(i) as *mut __m256i, v);
                    i += 16;
                }
                for i in i..w {
                    dst[i] = (u16::from(plane[in_near + i])) << 4;
                }
            }
            R_V2 => {
                let near = plane.as_ptr().add(in_near);
                let far = plane.as_ptr().add(in_far);
                let mut i = 0usize;
                while i + 16 <= w {
                    let a = _mm256_mullo_epi16(load16_u8_epi16(near.add(i)), three);
                    let b = _mm256_add_epi16(a, load16_u8_epi16(far.add(i)));
                    let v = _mm256_slli_epi16(b, 2);
                    _mm256_storeu_si256(dst_p.add(i) as *mut __m256i, v);
                    i += 16;
                }
                for i in i..w {
                    dst[i] = ((3 * i32::from(plane[in_near + i]) + i32::from(plane[in_far + i])) << 2)
                        as u16;
                }
            }
            R_H2 | R_HV2 => {
                // H2：near≡far；HV2：竖直混合近/远源行（`cs::row16` 同款路由）
                let far = if kind == R_H2 { in_near } else { in_far };
                hv2_row_avx2(dst_p, plane, in_near, far, w, three);
            }
            _ => {
                // Generic：逐 i 复制 hs 份（`cs::row16` 同款标量）。
                for i in 0..w {
                    let v = (u16::from(plane[in_near + i])) << 4;
                    for j in 0..hs {
                        dst[i * hs + j] = v;
                    }
                }
            }
        }
    }

    /// `Hv2Row`（`JpegResample.Hv2Row` + `Hv2V256`）：边缘竖直-only 混合，向量覆盖
    /// i=1..w-1 的连续 16 位组，余量回标量。整数逐位恒等。
    #[target_feature(enable = "avx2")]
    unsafe fn hv2_row_avx2(dst: *mut u16, plane: &[u8], near: usize, far: usize, w: usize, three: __m256i) {
        let t1_0 = t_cs(plane, near, far, 0);
        if w == 1 {
            let v = (t1_0 << 2) as u16;
            *dst = v;
            *dst.add(1) = v;
            return;
        }
        *dst = (t1_0 << 2) as u16;
        let np = plane.as_ptr().add(near);
        let fp = plane.as_ptr().add(far);
        let mut i = 1usize;
        while i + 16 <= w {
            let nprev = np.add(i - 1);
            let fprev = fp.add(i - 1);
            let tp = _mm256_add_epi16(_mm256_mullo_epi16(load16_u8_epi16(nprev), three), load16_u8_epi16(fprev));
            let tc = _mm256_add_epi16(_mm256_mullo_epi16(load16_u8_epi16(np.add(i)), three), load16_u8_epi16(fp.add(i)));
            let a = _mm256_add_epi16(_mm256_mullo_epi16(tp, three), tc);
            let b = _mm256_add_epi16(_mm256_mullo_epi16(tc, three), tp);
            let lo = _mm256_unpacklo_epi16(a, b);
            let hi = _mm256_unpackhi_epi16(a, b);
            let p0 = _mm256_permute2f128_si256(lo, hi, 0x20);
            let p1 = _mm256_permute2f128_si256(lo, hi, 0x31);
            _mm256_storeu_si256(dst.add(2 * i - 1) as *mut __m256i, p0);
            _mm256_storeu_si256(dst.add(2 * i + 15) as *mut __m256i, p1);
            i += 16;
        }
        // 标量余量（滚动 t1，与 `cs::hv2_row` 同构；整数恒等）
        let mut t1 = t_cs(plane, near, far, i - 1);
        for q in i..w {
            let t0 = t1;
            t1 = t_cs(plane, near, far, q);
            *dst.add(2 * q - 1) = (3 * t0 + t1) as u16;
            *dst.add(2 * q) = (3 * t1 + t0) as u16;
        }
        *dst.add(2 * w - 1) = (t_cs(plane, near, far, w - 1) << 2) as u16;
    }

    /// `Row`：`Row16` 后 `(v + 8) >> 4` 取整到 8 位（向量尾微量）。等价 `cs::row8`。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn row8_avx2(
        kind: u8,
        dst: &mut [u8],
        scratch: &mut [u16],
        plane: &[u8],
        in_near: usize,
        in_far: usize,
        w: usize,
        hs: usize,
    ) {
        row16_avx2(kind, scratch, plane, in_near, in_far, w, hs);
        let n = output_count(kind, w, hs);
        let d = dst.as_mut_ptr();
        let add8 = _mm256_set1_epi16(8);
        let mut i = 0usize;
        while i + 16 <= n {
            let v = _mm256_loadu_si256(scratch.as_ptr().add(i) as *const __m256i);
            let x = _mm256_srli_epi16(_mm256_add_epi16(v, add8), 4);
            let p = _mm256_packus_epi16(x, x);
            _mm_storeu_si128(d.add(i) as *mut __m128i, _mm256_castsi256_si128(p));
            i += 16;
        }
        for i in i..n {
            dst[i] = ((scratch[i] + 8) >> 4) as u8;
        }
    }

    // ------------------------------------------------------------------
    // T.871 浮点颜色换算（`JpegColor.Ycc` + `PackSaturate`；lane = 像素）
    // ------------------------------------------------------------------

    /// 8 个 u8 → 8 个 i32（零扩展，`JpegColor.Load8(ref byte)`）。
    #[target_feature(enable = "avx2")]
    unsafe fn load8_u8_epi32(p: *const u8) -> __m256i {
        _mm256_cvtepu8_epi32(_mm_loadl_epi64(p as *const __m128i))
    }

    /// 8 个 u16 → 8 个 i32（零扩展，`Load8(ref ushort)`）。
    #[target_feature(enable = "avx2")]
    unsafe fn load8_u16_epi32(p: *const u16) -> __m256i {
        _mm256_cvtepu16_epi32(_mm_loadu_si128(p as *const __m128i))
    }

    /// 8 像素 YCbCr → 32 字节 RGBA/BGRA（`Ycc` lane 恒等 + `PackSaturate` bgr=false；
    /// `bgra` 时同一 pack 路径仅换 vshufb 掩码输出 b,g,r,a/px，一次 shuffle、零额外 pass）。
    #[target_feature(enable = "avx2")]
    unsafe fn ycc_pack_rgba(y: __m256i, cb: __m256i, cr: __m256i, bgra: bool) -> __m256i {
        let kr = _mm256_set1_ps(KR);
        let kgb = _mm256_set1_ps(KGB);
        let kgr = _mm256_set1_ps(KGR);
        let kb = _mm256_set1_ps(KB);
        let yv = _mm256_cvtepi32_ps(y);
        let cbv = _mm256_cvtepi32_ps(cb);
        let crv = _mm256_cvtepi32_ps(cr);
        let r = _mm256_add_ps(yv, _mm256_mul_ps(crv, kr));
        let g = _mm256_add_ps(
            _mm256_add_ps(yv, _mm256_mul_ps(cbv, kgb)),
            _mm256_mul_ps(crv, kgr),
        );
        let b = _mm256_add_ps(yv, _mm256_mul_ps(cbv, kb));
        let half = _mm256_set1_ps(0.5);
        let ri = _mm256_cvttps_epi32(_mm256_add_ps(r, half));
        let gi = _mm256_cvttps_epi32(_mm256_add_ps(g, half));
        let bi = _mm256_cvttps_epi32(_mm256_add_ps(b, half));
        // packssdw + packuswb = trunc(v+0.5) 后 clamp[0,255]（`PackSaturate`）
        let lo = _mm256_packs_epi32(ri, gi);
        let hi = _mm256_packs_epi32(bi, _mm256_set1_epi32(255));
        let px = _mm256_packus_epi16(lo, hi);
        // pack 后每 128-lane 字节序 = [r0,r1,r2,r3 | g0,g1,g2,g3 | b0,b1,b2,b3 | a0..a3]
        // （像素 0-3；高 128-lane 同形装像素 4-7）。RGBA 掩码：out 像素 j 的第 k 通道 =
        // px[4k+j]（k=0,1,2 为 r,g,b，k=3 为 alpha）。
        // BGRA 掩码：把每像素输出序换成 b,g,r,a——像素 j 输出 [px[8+j],px[4+j],px[j],px[12+j]]。
        // 与 RGBA 同一 pack 路径、只换一次掩码，零额外 pass。
        let shuf = if bgra {
            _mm256_setr_epi8(
                8, 4, 0, 12, 9, 5, 1, 13, 10, 6, 2, 14, 11, 7, 3, 15, 8, 4, 0, 12, 9, 5, 1, 13,
                10, 6, 2, 14, 11, 7, 3, 15,
            )
        } else {
            _mm256_setr_epi8(
                0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15, 0, 4, 8, 12, 1, 5, 9, 13, 2,
                6, 10, 14, 3, 7, 11, 15,
            )
        };
        _mm256_shuffle_epi8(px, shuf)
    }

    /// 8 像素 RGBA（含 255 alpha）→ 目标 `out_bpp`（3=RGB / 4=RGBA）写入。
    #[target_feature(enable = "avx2")]
    unsafe fn store_bpp8(px: __m256i, dst: *mut u8, out_bpp: usize) {
        if out_bpp == 4 {
            _mm256_storeu_si256(dst as *mut __m256i, px);
        } else {
            // out_bpp == 3：每 lane 去掉 alpha（vpshufb 通道内重组）
            let m3 = _mm_setr_epi8(0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, 15, 15, 15, 15);
            let lo_i = _mm256_castsi256_si128(px); // p0..p3（RGBA）
            let hi_i = _mm256_extracti128_si256::<1>(px); // p4..p7（RGBA）
            let rlo = _mm_shuffle_epi8(lo_i, m3);
            let rhi = _mm_shuffle_epi8(hi_i, m3);
            _mm_storel_epi64(dst as *mut __m128i, rlo);
            _mm_storeu_si32(dst.add(8), _mm_srli_si128(rlo, 8));
            _mm_storel_epi64(dst.add(12) as *mut __m128i, rhi);
            _mm_storeu_si32(dst.add(20), _mm_srli_si128(rhi, 8));
        }
    }

    /// 16× 色度（subsampled）：`cb16 − 2048` 先 int 后转 f32（`YccRow16V256` + 标量尾）。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn ycc_row16_avx2(
        y: &[u8],
        cb16: &[u16],
        cr16: &[u16],
        out: &mut [u8],
        n: usize,
        out_bpp: usize,
        bgra: bool,
    ) {
        let bias = _mm256_set1_epi32(2048);
        let yp = y.as_ptr();
        let cbp = cb16.as_ptr();
        let crp = cr16.as_ptr();
        let mut i = 0usize;
        while i + 8 <= n {
            let yv = load8_u8_epi32(yp.add(i));
            let cbv = _mm256_sub_epi32(load8_u16_epi32(cbp.add(i)), bias);
            let crv = _mm256_sub_epi32(load8_u16_epi32(crp.add(i)), bias);
            let px = ycc_pack_rgba(yv, cbv, crv, bgra);
            store_bpp8(px, out.as_mut_ptr().add(i * out_bpp), out_bpp);
            i += 8;
        }
        // 标量尾（`cs::ycc_row16` 逐句镜像）
        for i in i..n {
            let yf = f32::from(y[i]);
            let cb = (i32::from(cb16[i]) - 2048) as f32;
            let cr = (i32::from(cr16[i]) - 2048) as f32;
            let r = yf + cr * KR;
            let g = (yf + cb * KGB) + cr * KGR;
            let b = yf + cb * KB;
            let o = i * out_bpp;
            if bgra {
                out[o] = (b + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 1] = (g + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 2] = (r + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
            } else {
                out[o] = (r + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 1] = (g + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 2] = (b + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
            }
            for _ in 3..out_bpp {
                out[o + 3] = 255;
            }
        }
    }

    /// 8 位全分辨率色度（4:4:4）：`(cb << 4) − 2048` 先 int 后转 f32（`YccRow8V256` + 标量尾）。
    #[target_feature(enable = "avx2")]
    pub(crate) unsafe fn ycc_row8_avx2(
        y: &[u8],
        cb: &[u8],
        cr: &[u8],
        out: &mut [u8],
        n: usize,
        out_bpp: usize,
        bgra: bool,
    ) {
        let bias = _mm256_set1_epi32(2048);
        let yp = y.as_ptr();
        let cbp = cb.as_ptr();
        let crp = cr.as_ptr();
        let mut i = 0usize;
        while i + 8 <= n {
            let yv = load8_u8_epi32(yp.add(i));
            let cbv = _mm256_sub_epi32(_mm256_slli_epi32(load8_u8_epi32(cbp.add(i)), 4), bias);
            let crv = _mm256_sub_epi32(_mm256_slli_epi32(load8_u8_epi32(crp.add(i)), 4), bias);
            let px = ycc_pack_rgba(yv, cbv, crv, bgra);
            store_bpp8(px, out.as_mut_ptr().add(i * out_bpp), out_bpp);
            i += 8;
        }
        // 标量尾（`cs::ycc_row8` 逐句镜像）
        for i in i..n {
            let yf = f32::from(y[i]);
            let cb = ((i32::from(cb[i]) << 4) - 2048) as f32;
            let cr = ((i32::from(cr[i]) << 4) - 2048) as f32;
            let r = yf + cr * KR;
            let g = (yf + cb * KGB) + cr * KGR;
            let b = yf + cb * KB;
            let o = i * out_bpp;
            if bgra {
                out[o] = (b + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 1] = (g + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 2] = (r + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
            } else {
                out[o] = (r + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 1] = (g + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
                out[o + 2] = (b + 0.5f32).clamp(0.0, 255.0) as i32 as u8;
            }
            for _ in 3..out_bpp {
                out[o + 3] = 255;
            }
        }
    }

    // ------------------------------------------------------------------
    // P-B1 测量探针（release `#[ignore]`，仅测「去掉某个转置」的上限，不做字节恒等）
    // ------------------------------------------------------------------

    /// 8×8 转置stub：正常（false）或直通（true 时跳过转置——仅测量用，输出不对）。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    #[target_feature(enable = "avx2")]
    unsafe fn trans_or_pass_ps(skip: bool, r0: &mut __m256, r1: &mut __m256, r2: &mut __m256, r3: &mut __m256, r4: &mut __m256, r5: &mut __m256, r6: &mut __m256, r7: &mut __m256) {
        if !skip {
            transpose_ps(r0, r1, r2, r3, r4, r5, r6, r7);
        }
    }

    /// P-B1 变体内核（skip_t1 / skip_t2）：其余与当前 idct8x8_avx2 逐句一致。
    #[cfg(test)]
    #[target_feature(enable = "avx2")]
    unsafe fn idct8x8_avx2_variant(
        data: &[i16; 64],
        out: &mut [u8],
        offset: usize,
        stride: usize,
        skip_t1: bool,
        skip_t2: bool,
    ) {
        let d = data.as_ptr();
        let f0 = load_row_f32(d, 0);
        let f1 = load_row_f32(d, 1);
        let f2 = load_row_f32(d, 2);
        let f3 = load_row_f32(d, 3);
        let f4 = load_row_f32(d, 4);
        let f5 = load_row_f32(d, 5);
        let f6 = load_row_f32(d, 6);
        let f7 = load_row_f32(d, 7);
        let (mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7) =
            idct_1d256(f0, f1, f2, f3, f4, f5, f6, f7);
        trans_or_pass_ps(skip_t1, &mut r0, &mut r1, &mut r2, &mut r3, &mut r4, &mut r5, &mut r6, &mut r7);
        let (mut c0, mut c1, mut c2, mut c3, mut c4, mut c5, mut c6, mut c7) =
            idct_1d256(r0, r1, r2, r3, r4, r5, r6, r7);
        trans_or_pass_ps(skip_t2, &mut c0, &mut c1, &mut c2, &mut c3, &mut c4, &mut c5, &mut c6, &mut c7);
        let bias = _mm256_set1_ps(BIAS);
        let p01 = _mm256_packs_epi32(
            _mm256_cvttps_epi32(_mm256_add_ps(c0, bias)),
            _mm256_cvttps_epi32(_mm256_add_ps(c1, bias)),
        );
        let p23 = _mm256_packs_epi32(
            _mm256_cvttps_epi32(_mm256_add_ps(c2, bias)),
            _mm256_cvttps_epi32(_mm256_add_ps(c3, bias)),
        );
        let p45 = _mm256_packs_epi32(
            _mm256_cvttps_epi32(_mm256_add_ps(c4, bias)),
            _mm256_cvttps_epi32(_mm256_add_ps(c5, bias)),
        );
        let p67 = _mm256_packs_epi32(
            _mm256_cvttps_epi32(_mm256_add_ps(c6, bias)),
            _mm256_cvttps_epi32(_mm256_add_ps(c7, bias)),
        );
        let row_order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        let b0123 = _mm256_permutevar8x32_epi32(_mm256_packus_epi16(p01, p23), row_order);
        let b4567 = _mm256_permutevar8x32_epi32(_mm256_packus_epi16(p45, p67), row_order);
        let dst = out.as_mut_ptr().add(offset);
        let l0 = _mm256_extracti128_si256::<0>(b0123);
        let l1 = _mm256_extracti128_si256::<1>(b0123);
        let l2 = _mm256_extracti128_si256::<0>(b4567);
        let l3 = _mm256_extracti128_si256::<1>(b4567);
        let rows = [
            _mm_cvtsi128_si64(l0) as u64,
            _mm_extract_epi64::<1>(l0) as u64,
            _mm_cvtsi128_si64(l1) as u64,
            _mm_extract_epi64::<1>(l1) as u64,
            _mm_cvtsi128_si64(l2) as u64,
            _mm_extract_epi64::<1>(l2) as u64,
            _mm_cvtsi128_si64(l3) as u64,
            _mm_extract_epi64::<1>(l3) as u64,
        ];
        for (r, &v) in rows.iter().enumerate() {
            core::ptr::write_unaligned(dst.add(r * stride) as *mut u64, v);
        }
    }

    /// 逐转置消融的吞吐（P-B1 上限测量）。
    #[cfg(test)]
    mod p_b1_probe {
        use super::*;
        use std::time::Instant;

        /// 恒等输入验证 pack_column_rows_to_bytes：I_k[j] = j*8+k（0..63 各不相同），
        /// 期望输出行 r = [r*8+0 .. r*8+7]。
        #[test]
        #[ignore]
        fn pack_assembly_identity() {
            if !crate::codecs::jpeg::avx2::avx2_enabled() {
                eprintln!("SKIP non-avx2");
                return;
            }
            let mk = |k: i32| -> __m256i {
                // SAFETY: 本测试进程已支持 AVX2（调用方条件为真才运行）
                unsafe {
                    _mm256_setr_epi32(0 * 8 + k, 1 * 8 + k, 2 * 8 + k, 3 * 8 + k, 4 * 8 + k, 5 * 8 + k, 6 * 8 + k, 7 * 8 + k)
                }
            };
            // SAFETY: 测试目标函数自身 target_feature；本机已支持 AVX2（调用方在 p_b1_probe 内）
            let (b0123, b4567) = unsafe {
                pack_column_rows_to_bytes(mk(0), mk(1), mk(2), mk(3), mk(4), mk(5), mk(6), mk(7))
            };
            let mut got = [0u8; 64];
            unsafe {
                _mm_storeu_si128(got.as_mut_ptr() as *mut _, _mm256_castsi256_si128(b0123));
                let h0 = _mm256_extracti128_si256::<1>(b0123);
                _mm_storeu_si128(got.as_mut_ptr().add(16) as *mut _, h0);
                _mm_storeu_si128(got.as_mut_ptr().add(32) as *mut _, _mm256_castsi256_si128(b4567));
                let h1 = _mm256_extracti128_si256::<1>(b4567);
                _mm_storeu_si128(got.as_mut_ptr().add(48) as *mut _, h1);
            }
            for r in 0..8 {
                for c in 0..8 {
                    let exp = (r * 8 + c) as u8;
                    assert_eq!(got[r * 8 + c], exp, "row{r},col{c}: got {} want {exp}", got[r * 8 + c]);
                }
            }
        }

        #[test]
        #[ignore]
        fn transpose_ablation_throughput() {
            let mut rng = 0x9E37_79B9u64;
            let mut next = move || {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (rng >> 33) as u32
            };
            let blocks_n = 512usize;
            let mut blocks: Vec<[i16; 64]> = (0..blocks_n)
                .map(|_| {
                    let mut b = [0i16; 64];
                    for v in b.iter_mut() {
                        *v = (next() % 32000) as i16;
                    }
                    b
                })
                .collect();
            let mut out = vec![0u8; blocks_n * 64];
            let iters = 30_000usize;
            let mut time = |skip_t1: bool, skip_t2: bool, tag: &str| {
                let t0 = Instant::now();
                let mut sink: u64 = 0;
                for _ in 0..iters {
                    for (i, blk) in blocks.iter_mut().enumerate() {
                        unsafe {
                            idct8x8_avx2_variant(blk, &mut out[i * 64..], 0, 8, skip_t1, skip_t2)
                        };
                    }
                    sink = sink.wrapping_add(out[0] as u64);
                }
                let ns = t0.elapsed().as_secs_f64() * 1e9 / (iters as f64 * blocks_n as f64);
                println!("PB1_ABLATION {tag}: ns/block={ns:.2} (sink={sink})");
            };
            time(false, false, "base(T1=T2)");
            time(true, false, "skip_T1      ");
            time(false, true, "skip_T2      ");
            time(true, true, "skip_T1+T2   ");
        }
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) use kernels::{
    dequant_idct8x8_avx2, dequant_idct8x8_sparse_avx2, idct4x4_avx2, idct8x8_avx2,
    idct8x8_sparse_avx2, row16_avx2, row8_avx2, ycc_row16_avx2, ycc_row8_avx2,
};
