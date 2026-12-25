// ===========================================================================
// A1 WordWrap 段索引 · 投影与断行（设计 `target/design-a1-wordwrap.md` D2/D8/B1）
//
// 段投影语义（B0 不变量 1/2）：
// - **段表槽 = 折叠后可视行 index**：`seg_prefix[i]` = 前 i 个（折叠后）可视行的
//   累计段数（`seg_prefix[0] = 0`，槽 i 对应可视行 i−1）；总段数 = `*seg_prefix.last()`。
// - 每个可视行的段数 = 其逻辑行在 `wrap_width_px` 下的 wrap 断行段数
//   （gpui `shape_text(Some(wrap_px))` 的 `wrap_boundaries+1` 是唯一事实源，D2）。
//   未 shape 的行占位 1 段（wrap=false 恒等；wrap=true 惰性由视图层经 `wrap_cache`
//   计算后 [`WrapIndex::set_segment_count`] 修正——「超窗估计占位 + 可见窗真值」，D8a）。
// - 折叠先于 wrap（D4）：隐藏行 0 段、首行 1..N 段，本表只对「折叠后可视行」建槽。
//
// 视角层（`editor` crate）在 `rows::build_rows` 每帧只物化窗口内段、经 `wrap_cache`
// ℞ 复用 `WrappedLine`（R6 滚动零重排）；本模块只维护「段数簿记」这一份纯状态，
// 不触碰文本/渲染。
//
// wrap=false 恒走旧路径：段表 1:1（每逻辑行 1 段），本投影退化为恒等映射。
// ===========================================================================

use gpui::{Pixels, SharedString, WindowTextSystem, px};
use std::ops::Range;

/// wrap 断行宽（px）= 文本区可视宽（D1：`wrap_w = harea_w = avail_w − gutter`）。
/// 宽度 ≤ 0（度量未就绪 / 视口无文本区宽）→ `None`（恒单段、禁 wrap）。
pub fn wrap_width_from(harea_w_px: f32) -> Option<f32> {
    (harea_w_px > 0.5).then_some(harea_w_px)
}

/// 单逻辑行按 `wrap_px` 断行后的**可视段数**（gpui `shape_text(Some(wrap_px))` 是
/// 唯一事实源，D2；`wrap_boundaries+1`）。入口守卫：空行 / 无效宽度 / shape 失败
/// → 1（单段恒等，wrap=false 同款兜底）。`font_size` 与 `font`（等宽族名）决定字形宽，
/// 必须与渲染/命中同源（见视图层 `wrap_row_layout`）。
pub fn wrap_segments(
    ts: &WindowTextSystem,
    text: SharedString,
    font: &str,
    font_size: Pixels,
    wrap_px: f32,
) -> usize {
    if text.is_empty() || wrap_px <= 0. {
        return 1;
    }
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(font),
        color: gpui::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let n: usize = match ts.shape_text(
        text,
        font_size,
        std::slice::from_ref(&run),
        Some(px(wrap_px)),
        None,
    ) {
        Ok(wrapped) => wrapped
            .iter()
            .map(|wl| wl.wrap_boundaries().len() + 1)
            .sum(),
        Err(_) => 0,
    };
    n.max(1)
}

/// 单个 gpui `WrappedLine` 的可视段数（`wrap_boundaries+1`；与 [`wrap_segments`] 同一口径）。
pub fn wrap_segment_count(wl: &gpui::WrappedLine) -> usize {
    wl.wrap_boundaries().len() + 1
}

/// 由 gpui `WrappedLine` 的 wrap 边界切出**行内字节区间**（段 0..N：
/// `[0,b0) [b0,b1) … [bN−1,len)`）。`WrapBoundary{run_ix,glyph_ix}` 指「断点前最后
/// glyph」，取其 `glyph.index`（原文本字节偏移）即该段尾字节——与
/// `position_for_index` / `closest_index_for_position` 同源（A2），不会劈开多字节字符。
pub fn wrap_segment_ranges(wl: &gpui::WrappedLine) -> Vec<Range<usize>> {
    let mut ranges = Vec::with_capacity(wl.wrap_boundaries().len() + 1);
    let mut start = 0usize;
    for b in wl.wrap_boundaries() {
        let run = &wl.runs()[b.run_ix];
        // 防呆夹紧：glyph 字节偏移理论上单调，夹到 `[start, len]` 保证切分不越界/不倒退。
        let idx = run.glyphs[b.glyph_ix].index.clamp(start, wl.len());
        ranges.push(start..idx);
        start = idx;
    }
    ranges.push(start..wl.len());
    ranges
}

/// 折叠后可视行 → wrap 断行**段数前缀表**（Monaco `LinesLayout` 前缀和 + 二分镜像；
/// 维护姿势对齐 [`crate::editor::fold::FoldMap::set_total`]）。
///
/// 语义：`seg_prefix.len() = 可视行数 + 1`；槽 `i`（0 基）=`前 i 个可视行的累计段数`，
/// 可视行 `v` 的段数 = `seg_prefix[v+1] − seg_prefix[v]`。未修正的行占位 1 段
/// （新增槽续 1 段、`mark_edit` 复位恒等、`set_segment_count` 惰性修正）。
#[derive(Clone, Debug, Default)]
pub struct WrapIndex {
    /// 累计段数前缀（`seg_prefix[0] = 0`；总段数 = `*last`）。
    seg_prefix: Vec<u32>,
    /// 该段表所属的 wrap 宽度（px）。视图层 `sync_wrap_width` 写入；宽度变化 →
    /// `mark_edit`（下一帧逐行重算失效段数）。
    width_px: f32,
    /// 段表是否待重算（编辑 / 切档 / 换宽 / 折叠变化置位；惰性修正见
    /// [`Self::set_segment_count`]）。
    dirty: bool,
    /// D8 后台收敛前沿：下一个待 shape 校正为真值的（折叠后）可视行下标。
    /// 由 [`Self::rebuild_estimate`] / [`Self::mark_edit`] / [`Self::set_total`]
    /// 复位为 0（表重建=全部待校正）；视图层每帧按预算经 [`Self::set_segment_count`]
    /// 逐行校正并 [`Self::advance_converge`] 推进。`>= 可视行数` = 已全量收敛。
    ///
    /// `set_segment_count`（可见窗物化）不改它——那是任意行的「局部真值」，与后台
    /// 前沿正交；后台到该行时 delta=0 即 no-op，幂等收敛（D8a）。
    converge_next: usize,
}

impl WrapIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// 视觉总段数（O(1)）。空表（未 `set_total`）= 0。
    pub fn total_rows(&self) -> usize {
        *self.seg_prefix.last().unwrap_or(&0) as usize
    }

    /// 同步到「折叠后可视行数」`total`（`FoldMap::set_total` 同款维护姿势）：
    /// - 扩展：新增槽按「每可视行 1 段」续排（占位；可见窗真值由
    ///   [`Self::set_segment_count`] 惰性修正）；
    /// - 缩短：截断前缀。
    /// 行数变化 = 文本/折叠结构变化，置 `dirty`；`width_px` 由视图层单独维护。
    pub fn set_total(&mut self, total: usize) {
        if self.seg_prefix.is_empty() {
            self.seg_prefix.push(0);
        }
        let want = total.max(1).saturating_add(1);
        let have = self.seg_prefix.len();
        if have < want {
            let last = *self.seg_prefix.last().unwrap_or(&0);
            self.seg_prefix.reserve(want - have);
            for i in 0..(want - have) {
                self.seg_prefix.push(last + i as u32 + 1);
            }
        } else if have > want {
            self.seg_prefix.truncate(want);
        }
        // D8：行数变化 = 全部段数需按新行集重新校正 → 收敛前沿复位，后台摊平重跑。
        self.converge_next = 0;
        self.dirty = true;
    }

    /// 全表复位为恒等（每行 1 段）并置脏——wrap 开关 / 断行宽变化 / 折叠结构变化后，
    /// 下一帧由视图层按可见窗逐行重算并修正。给出当前可视行数（含语义：宽度变化
    /// 不改可视行数，只清空已算的段数，保留行数规模）。
    pub fn mark_edit(&mut self) {
        let len = self.seg_prefix.len();
        self.seg_prefix.clear();
        self.seg_prefix.reserve(len);
        for i in 0..len {
            self.seg_prefix.push(i as u32);
        }
        // D8：回恒等占位（1 段/行）后，所有行段数待后台校正 → 前沿复位。
        self.converge_next = 0;
        self.dirty = true;
    }

    /// 当前段表所属 wrap 宽度（px）。
    pub fn width_px(&self) -> f32 {
        self.width_px
    }

    /// 更新段表所属 wrap 宽度（视图层渲染期写入）。宽度变化（> 0.5px）→
    /// [`Self::mark_edit`]（段数值按旧宽不再可信）。返回是否变化。
    pub fn set_width(&mut self, width_px: f32) -> bool {
        let changed = (width_px - self.width_px).abs() > 0.5;
        self.width_px = width_px;
        if changed {
            self.mark_edit();
        }
        changed
    }

    /// 是否待重算（测试探针 / 惰性修正时机判断）。
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// D8：用「逐（折叠后）可视行段数」重建整个前缀——**字符宽预算占位**（比恒 1 段
    /// 更接近真值）：`estimates[v]` 由视图层按「行字符数 ÷（断行宽÷字宽）」近似给出，
    /// ≥1。重建后置 `converge_next=0`（后台摊平逐行 shape 校正至精确，D8a）。
    /// 参数即行数（`estimates.len()` = 可视行数）；与 [`Self::set_total`] 的行数语义
    /// 同源（缩短/超长由调用方保证；此处按 `estimates` 精确重建）。
    pub fn rebuild_estimate(&mut self, estimates: &[usize]) {
        let want = estimates.len().max(1).saturating_add(1);
        self.seg_prefix.clear();
        self.seg_prefix.reserve(want);
        self.seg_prefix.push(0);
        let mut acc = 0u32;
        for &e in estimates {
            acc = acc.saturating_add(e.max(1) as u32);
            self.seg_prefix.push(acc);
        }
        self.converge_next = 0;
        self.dirty = true;
    }

    /// D8：后台收敛前沿——下一个待 shape 校正的可视行（测试探针 / 收敛进度）。
    pub fn converge_next(&self) -> usize {
        self.converge_next
            .min(self.seg_prefix.len().saturating_sub(1))
    }

    /// D8：后台收敛推进到 `upto`（夹在可视行数内）。已收敛（`upto` 覆盖全部行）后
    /// 前沿停在行数上，后续 `is_converged()` 恒 true。
    pub fn advance_converge(&mut self, upto: usize) {
        self.converge_next = upto.min(self.seg_prefix.len().saturating_sub(1));
    }

    /// ISSUE#4：把收敛前沿回缩到 `to_vis`（受影响首可视行）——**行内编辑**（不改行
    /// 结构、不触发 `rebuild_estimate`）会让已收敛/半收敛表的受影响行及以后段数 stale
    /// （`is_converged` 会「谎报」精确）。回缩后后台摊平自该行重新 shape 校正：
    /// `min(当前前沿, to_vis)` 保证不浪费重扫已被校正的前段。幂等；空表（未种子）
    /// 无操作。行数变化类编辑走 `wrap_sync_after_rows`（重建 + 前沿 0），两者不冲突。
    pub fn rewind_converge(&mut self, to_vis: usize) {
        self.converge_next = self.converge_next.min(to_vis);
    }

    /// D8：是否已全量收敛（`total_rows == Σ(boundaries+1)` 精确；后台摊平跑完）。
    /// 未初始化（空表）视作已收敛（无事可做）。
    pub fn is_converged(&self) -> bool {
        self.converge_next >= self.seg_prefix.len().saturating_sub(1)
    }

    /// 可视行 `vis` 的段数（O(1)；越界夹到末行；空表 → 1）。
    pub fn segment_count(&self, vis: usize) -> usize {
        if self.seg_prefix.len() < 2 {
            return 1;
        }
        let last = self.seg_prefix.len().saturating_sub(2);
        let vis = vis.min(last);
        self.seg_prefix[vis + 1].saturating_sub(self.seg_prefix[vis]) as usize
    }

    /// 可视行 `vis` 的**首段**全局段下标（正向映射；`line_of_seg` 的逆）。
    /// 越界夹到末行；空表 → 0。
    pub fn segment_of_visual(&self, vis: usize) -> usize {
        if self.seg_prefix.len() < 2 {
            return 0;
        }
        let vis = vis.min(self.seg_prefix.len().saturating_sub(2));
        self.seg_prefix[vis] as usize
    }

    /// 把可视行 `vis` 的段数修正为 `new_count`（惰性；不变 → no-op，避免无谓 O(N)
    /// 尾部平移）。尾部前缀平移 O(N)（P1 实现；大文档硬化为「后台全量修正」，D8a）。
    pub fn set_segment_count(&mut self, vis: usize, new_count: usize) {
        if vis + 1 >= self.seg_prefix.len() {
            return;
        }
        let old = self.seg_prefix[vis + 1].saturating_sub(self.seg_prefix[vis]) as i64;
        let new = new_count.max(1) as i64;
        let delta = new - old;
        if delta == 0 {
            return;
        }
        for p in &mut self.seg_prefix[vis + 1..] {
            *p = (*p as i64 + delta) as u32;
        }
    }

    /// ISSUE#5：对可视行窗口 `[start, end)` **批量**修正段数为精确真值（`exact(v)`），
    /// 一帧一次——把 `converge_wrap_segments` 从「每行一次 O(N) 尾部平移（O(N×budget)/帧）」
    /// 降为 **O(N)/帧**（真值收集 + 一次整段尾部平移）。窗口内逐行先算 delta（O(1)/行，
    /// 读旧前缀），就地更新窗口槽；尾部 `[end+1..]` 前缀整体平移窗口净 delta（槽 `end`
    /// 已被窗口循环更新为旧值+净变，不再重复平移；这些行段数未变、只受前面累计影响）。
    /// 恒等窗口（全 delta=0）零尾部平移。返回窗口净段数变化。
    ///
    /// 与 [`Self::set_segment_count`] 功能等价（逐行某行校正后总前缀一致）；收敛驱动与
    /// 可见窗物化都走它/它保持幂等。`exact` 对窗口内每行给 ≥1 的真值。
    pub fn set_segment_counts_range(
        &mut self,
        start: usize,
        end: usize,
        mut exact: impl FnMut(usize) -> usize,
    ) -> i64 {
        let n = self.seg_prefix.len();
        if start + 1 >= n || end <= start {
            return 0;
        }
        let end = end.min(n - 1);
        // 一读一写两遍：先读窗口各行**旧**段数（写槽会被覆盖，不能边读边写）。
        let mut old_counts = Vec::with_capacity(end - start);
        for vis in start..end {
            old_counts.push(self.seg_prefix[vis + 1].saturating_sub(self.seg_prefix[vis]));
        }
        let mut new_total: u32 = self.seg_prefix[start];
        let mut delta_sum: i64 = 0;
        for (i, vis) in (start..end).enumerate() {
            let new = exact(vis).max(1) as u32;
            let old = old_counts[i];
            delta_sum += new as i64 - old as i64;
            new_total += new;
            self.seg_prefix[vis + 1] = new_total;
        }
        // 尾部整体平移窗口净 delta（窗口净变局部化，O(N) 一次；delta=0 即零平移）。
        // 注意从 `end+1` 起：前缀槽 `end`（= 行 end−1 的末位累计）已被窗口循环更新为
        // 旧值 + delta_sum，尾部再平移会双计。
        if delta_sum != 0 {
            for p in &mut self.seg_prefix[end + 1..] {
                *p = (*p as i64 + delta_sum) as u32;
            }
        }
        delta_sum
    }

    /// 全局段下标 → `(可视行, 段内下标)`（O(log N) 二分，对齐 `LinesLayout` 的
    /// `GetLineNumberAtOrAfterVerticalOffset`）。越界段 → 夹到末尾段。
    pub fn line_of_seg(&self, seg: usize) -> (usize, usize) {
        let n = self.seg_prefix.len();
        if n == 0 {
            return (0, 0);
        }
        let seg = seg.min(self.total_rows().saturating_sub(1));
        let i = self.seg_prefix.partition_point(|&p| p as usize <= seg);
        let vis = i.saturating_sub(1);
        let seg_i = seg.saturating_sub(self.seg_prefix[vis] as usize);
        (vis, seg_i)
    }
}

// ---------------------------------------------------------------------------
// 批量修正 ≡ 逐行修正 功能等价护栏（ISSUE#5；撤批量平移 / 平移索引错 = 红）。
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_set_segment_counts_equivalent_to_iterative() {
        // 5 可视行，初始估计全 1 段。
        let est = [1usize; 5];
        let mut batch = WrapIndex::default();
        batch.rebuild_estimate(&est);
        let mut iter = WrapIndex::default();
        iter.rebuild_estimate(&est);

        // 真值：行 1 变 3 段、行 3 变 2 段（其余不变）。
        let exact = [1usize, 3, 1, 2, 1];
        let delta = batch.set_segment_counts_range(0, exact.len(), |v| exact[v]);
        for v in 0..exact.len() {
            iter.set_segment_count(v, exact[v]);
        }
        assert_eq!(delta, 3, "窗口净变 = (3−1)+(2−1) = 3（总 5 → 8）");
        assert_eq!(batch.total_rows(), iter.total_rows());
        assert_eq!(batch.total_rows(), 8, "1+3+1+2+1 = 8");
        for v in 0..exact.len() {
            assert_eq!(batch.segment_count(v), exact[v], "批量：行 {v} 段数");
            assert_eq!(
                batch.segment_count(v),
                iter.segment_count(v),
                "与逐行等价：行 {v}"
            );
        }
        // line_of_seg 全局映射逐段等价（前缀保持一致判据）。
        for seg in 0..batch.total_rows() {
            assert_eq!(
                batch.line_of_seg(seg),
                iter.line_of_seg(seg),
                "段 {seg} 的可视行/段内映射"
            );
        }
        // 局部窗口（只改中间一行）同样等价：行 2 → 4 段。
        let mut b2 = WrapIndex::default();
        b2.rebuild_estimate(&est);
        b2.set_segment_counts_range(2, 3, |_| 4);
        let mut i2 = WrapIndex::default();
        i2.rebuild_estimate(&est);
        i2.set_segment_count(2, 4);
        assert_eq!(b2.total_rows(), i2.total_rows());
        assert_eq!(b2.total_rows(), 8, "1+1+4+1+1 = 8（总 5 → 8，净 +3）");
        // 恒等窗口（delta=0）不破坏前缀：再设同值 → total 不变。
        b2.set_segment_counts_range(2, 3, |_| 4);
        assert_eq!(b2.total_rows(), 8, "恒等批量零净变");
    }

    #[test]
    fn set_total_from_new_seeds_zero_prefix_and_roundtrips() {
        let mut idx = WrapIndex::new();
        idx.set_total(4);
        assert_eq!(idx.total_rows(), 4, "4 行 × 1 段");
        assert_eq!(idx.segment_of_visual(0), 0, "首段全局下标为 0");
        assert_eq!(idx.line_of_seg(0), (0, 0), "段 0 落在行 0 / 段内 0");
        for v in 0..4 {
            assert_eq!(idx.segment_of_visual(v), v, "行 {v} 首段");
            assert_eq!(idx.segment_count(v), 1, "行 {v} 占位 1 段");
            let base = idx.segment_of_visual(v);
            for i in 0..idx.segment_count(v) {
                assert_eq!(idx.line_of_seg(base + i), (v, i), "段 {base} 的 roundtrip");
            }
        }
        // 扩展既有表：前缀保持正确。
        idx.set_total(2);
        assert_eq!(idx.total_rows(), 2);
        idx.set_total(4);
        assert_eq!(idx.total_rows(), 4);
        assert_eq!(idx.segment_of_visual(3), 3);
    }

    #[test]
    fn set_total_zero_clamps_to_one_row() {
        let mut idx = WrapIndex::new();
        idx.set_total(0);
        assert_eq!(idx.total_rows(), 1, "0 行夹到 1 行");
        assert_eq!(idx.segment_count(0), 1);
        assert_eq!(idx.segment_of_visual(0), 0);
        assert_eq!(idx.line_of_seg(0), (0, 0));
    }

    #[test]
    fn empty_table_queries_are_safe() {
        let idx = WrapIndex::new();
        assert_eq!(idx.total_rows(), 0);
        assert_eq!(idx.segment_count(0), 1);
        assert_eq!(idx.segment_count(9), 1);
        assert_eq!(idx.segment_of_visual(0), 0);
        assert_eq!(idx.segment_of_visual(9), 0);

        let mut rebuilt = WrapIndex::new();
        rebuilt.rebuild_estimate(&[]);
        assert_eq!(rebuilt.total_rows(), 0, "空估计重建仍为 0 段");
        assert_eq!(rebuilt.segment_count(0), 1);
        assert_eq!(rebuilt.segment_of_visual(0), 0);

        // 非空越界行为不变：夹到末行。
        let mut idx = WrapIndex::new();
        idx.set_total(3);
        idx.set_segment_count(2, 2);
        assert_eq!(idx.segment_count(99), 2, "越界夹到末行段数");
        // 前缀 [0,1,2,4]：末行（行 2）首段 = 2。
        assert_eq!(idx.segment_of_visual(99), 2, "越界夹到末行首段");
    }

    #[test]
    fn seeded_core_mapping_matches_independent_counts_oracle() {
        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() >> 33) as usize % n
            }
        }

        fn check(
            idx: &WrapIndex,
            counts: &[usize],
            seed: u64,
            step: usize,
            op: &str,
            trace: &[String],
        ) {
            let rows = counts.len();
            let total: usize = counts.iter().sum();
            let ctx = || {
                format!(
                    "seed=0x{seed:016X} step={step} op={op}\n最近轨迹:\n{}",
                    trace.join("\n")
                )
            };
            assert_eq!(idx.total_rows(), total, "total_rows 不符\n{}", ctx());
            for v in 0..=rows + 2 {
                if rows == 0 {
                    assert_eq!(idx.segment_count(v), 1, "空表 segment_count({v})\n{}", ctx());
                    assert_eq!(
                        idx.segment_of_visual(v),
                        0,
                        "空表 segment_of_visual({v})\n{}",
                        ctx()
                    );
                } else {
                    let cv = v.min(rows - 1);
                    let expected_count = counts[cv];
                    let expected_start: usize = counts[..cv].iter().sum();
                    assert_eq!(
                        idx.segment_count(v),
                        expected_count,
                        "segment_count({v}) 不符\n{}",
                        ctx()
                    );
                    assert_eq!(
                        idx.segment_of_visual(v),
                        expected_start,
                        "segment_of_visual({v}) 不符\n{}",
                        ctx()
                    );
                }
            }
            for seg in 0..=total + 2 {
                let expected = if rows == 0 || total == 0 {
                    (0, 0)
                } else {
                    let clamped = seg.min(total - 1);
                    let mut acc = 0usize;
                    let mut found = None;
                    for (v, &c) in counts.iter().enumerate() {
                        if clamped < acc + c {
                            found = Some((v, clamped - acc));
                            break;
                        }
                        acc += c;
                    }
                    found.expect("oracle: clamped seg 必落入某行")
                };
                assert_eq!(
                    idx.line_of_seg(seg),
                    expected,
                    "line_of_seg({seg}) 不符\n{}",
                    ctx()
                );
            }
        }

        const SEEDS: [u64; 6] = [
            0x9E37_79B9_7F4A_7C15,
            0x1234_5678_9ABC_DEF1,
            0xDEAD_BEEF_CAFE_F00D,
            0x0BAD_F00D_DEAD_BEEF,
            0xAAAA_5555_CCCC_3333,
            0x0123_4567_89AB_CDEF,
        ];

        for &seed in &SEEDS {
            let mut rng = Lcg(seed);
            let mut idx = WrapIndex::new();
            let mut counts: Vec<usize> = Vec::new();
            let mut trace: Vec<String> = Vec::new();
            for step in 0..64 {
                let kind = rng.below(3);
                let op = match kind {
                    0 => {
                        let n = rng.below(33); // 0..=32 行
                        let mut estimates = Vec::with_capacity(n);
                        for _ in 0..n {
                            estimates.push(rng.below(7)); // 0..=6（含 0 测夹 1）
                        }
                        idx.rebuild_estimate(&estimates);
                        counts = estimates.iter().map(|&e| e.max(1)).collect();
                        format!("rebuild_estimate(len={n}, est={estimates:?})")
                    }
                    1 => {
                        let vis = rng.below(counts.len() + 3); // 含越界 no-op
                        let new_count = rng.below(7); // 0..=6（含 0 测夹 1）
                        idx.set_segment_count(vis, new_count);
                        if vis < counts.len() {
                            counts[vis] = new_count.max(1);
                        }
                        format!("set_segment_count(vis={vis}, n={new_count})")
                    }
                    _ => {
                        let total = rng.below(33); // 0..=32（含 0 测夹 1）
                        idx.set_total(total);
                        let want = total.max(1);
                        if counts.len() < want {
                            counts.resize(want, 1);
                        } else {
                            counts.truncate(want);
                        }
                        format!("set_total({total})")
                    }
                };
                trace.push(format!("step={step} {op} -> counts={counts:?}"));
                if trace.len() > 12 {
                    trace.remove(0);
                }
                check(&idx, &counts, seed, step, &op, &trace);
            }
        }
    }

    #[test]
    fn seeded_range_batch_matches_iterative_and_rebuild() {
        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() >> 33) as usize % n
            }
        }

        fn check(
            a: &WrapIndex,
            b: &WrapIndex,
            c: &WrapIndex,
            oracle_counts: &[usize],
            seed: u64,
            step: usize,
            start: usize,
            end: usize,
            op: &str,
            trace: &[String],
        ) {
            let rows = oracle_counts.len();
            let total: usize = oracle_counts.iter().sum();
            let ctx = || {
                format!(
                    "seed=0x{seed:016X} step={step} start={start} end={end} op={op}\n最近轨迹:\n{}",
                    trace.join("\n")
                )
            };
            assert_eq!(a.total_rows(), total, "A total_rows 不符\n{}", ctx());
            assert_eq!(b.total_rows(), a.total_rows(), "B total_rows 不符\n{}", ctx());
            assert_eq!(c.total_rows(), a.total_rows(), "C total_rows 不符\n{}", ctx());
            for v in 0..=rows + 2 {
                let cv = v.min(rows - 1);
                let expected_count = oracle_counts[cv];
                let expected_start: usize = oracle_counts[..cv].iter().sum();
                for (name, idx) in [("A", a), ("B", b), ("C", c)] {
                    assert_eq!(
                        idx.segment_count(v),
                        expected_count,
                        "{name} segment_count({v}) 不符\n{}",
                        ctx()
                    );
                    assert_eq!(
                        idx.segment_of_visual(v),
                        expected_start,
                        "{name} segment_of_visual({v}) 不符\n{}",
                        ctx()
                    );
                }
                assert_eq!(
                    a.segment_count(v),
                    b.segment_count(v),
                    "A/B segment_count({v}) 不一致\n{}",
                    ctx()
                );
                assert_eq!(
                    a.segment_count(v),
                    c.segment_count(v),
                    "A/C segment_count({v}) 不一致\n{}",
                    ctx()
                );
                assert_eq!(
                    a.segment_of_visual(v),
                    b.segment_of_visual(v),
                    "A/B segment_of_visual({v}) 不一致\n{}",
                    ctx()
                );
                assert_eq!(
                    a.segment_of_visual(v),
                    c.segment_of_visual(v),
                    "A/C segment_of_visual({v}) 不一致\n{}",
                    ctx()
                );
            }
            for seg in 0..total {
                let expected = {
                    let mut acc = 0usize;
                    let mut found = None;
                    for (v, &cnt) in oracle_counts.iter().enumerate() {
                        if seg < acc + cnt {
                            found = Some((v, seg - acc));
                            break;
                        }
                        acc += cnt;
                    }
                    found.expect("oracle: seg 必落入某行")
                };
                for (name, idx) in [("A", a), ("B", b), ("C", c)] {
                    assert_eq!(
                        idx.line_of_seg(seg),
                        expected,
                        "{name} line_of_seg({seg}) 不符\n{}",
                        ctx()
                    );
                }
                assert_eq!(
                    a.line_of_seg(seg),
                    b.line_of_seg(seg),
                    "A/B line_of_seg({seg}) 不一致\n{}",
                    ctx()
                );
                assert_eq!(
                    a.line_of_seg(seg),
                    c.line_of_seg(seg),
                    "A/C line_of_seg({seg}) 不一致\n{}",
                    ctx()
                );
            }
        }

        const SEEDS: [u64; 6] = [
            0x9E37_79B9_7F4A_7C15,
            0x1234_5678_9ABC_DEF1,
            0xDEAD_BEEF_CAFE_F00D,
            0x0BAD_F00D_DEAD_BEEF,
            0xAAAA_5555_CCCC_3333,
            0x0123_4567_89AB_CDEF,
        ];

        for &seed in &SEEDS {
            let mut rng = Lcg(seed);
            let rows = rng.below(24) + 1; // 1..=24
            let mut initial_counts = Vec::with_capacity(rows);
            for _ in 0..rows {
                initial_counts.push(rng.below(6) + 1); // 1..=6
            }
            let mut a = WrapIndex::new();
            let mut b = WrapIndex::new();
            let mut c = WrapIndex::new();
            a.rebuild_estimate(&initial_counts);
            b.rebuild_estimate(&initial_counts);
            c.rebuild_estimate(&initial_counts);
            let mut oracle_counts = initial_counts.clone();
            let mut trace: Vec<String> = Vec::new();
            for step in 0..64 {
                let start = rng.below(rows + 2); // 0..=rows+1（含越界 start）
                let end = rng.below(rows + 3); // 0..=rows+2（含空窗口/倒置/越界 end）
                let mut new_counts = Vec::with_capacity(rows);
                for _ in 0..rows {
                    new_counts.push(rng.below(7)); // 0..=6（含 0 测夹 1）
                }
                // oracle 按 set_segment_counts_range 实际语义：越界 start / 倒置 / 空窗口
                // no-op；有效窗口 [start, min(end, rows))，逐行 max(1) 夹下限。
                let oracle_delta = if start >= rows || end <= start {
                    0i64
                } else {
                    let eff_end = end.min(rows);
                    let mut d = 0i64;
                    for v in start..eff_end {
                        let new = new_counts[v].max(1);
                        d += new as i64 - oracle_counts[v] as i64;
                        oracle_counts[v] = new;
                    }
                    d
                };
                let a_delta = a.set_segment_counts_range(start, end, |vis| new_counts[vis]);
                for v in start..end.min(rows) {
                    b.set_segment_count(v, new_counts[v]);
                }
                c.rebuild_estimate(&oracle_counts);
                let op = format!(
                    "set_segment_counts_range(start={start}, end={end}, new={new_counts:?})"
                );
                trace.push(format!(
                    "step={step} {op} -> a_delta={a_delta} oracle_delta={oracle_delta} oracle_counts={oracle_counts:?}"
                ));
                if trace.len() > 12 {
                    trace.remove(0);
                }
                let ctx = || {
                    format!(
                        "seed=0x{seed:016X} step={step} start={start} end={end} op={op}\n最近轨迹:\n{}",
                        trace.join("\n")
                    )
                };
                assert_eq!(a_delta, oracle_delta, "净 delta 不符\n{}", ctx());
                check(
                    &a,
                    &b,
                    &c,
                    &oracle_counts,
                    seed,
                    step,
                    start,
                    end,
                    &op,
                    &trace,
                );
            }
        }
    }

    #[test]
    fn seeded_width_and_converge_controls_match_model() {
        // ---- 确定性边界：set_width 0.5px 阈值 / mark_edit / 收敛前沿越界 ----
        let mut empty = WrapIndex::new();
        assert!(
            (empty.width_px() - 0.0).abs() <= 1e-6,
            "新表初始宽度 0.0，实得 {}",
            empty.width_px()
        );
        assert!(!empty.is_dirty(), "新表 fresh 不脏");
        // 空表：无行可收敛，推进/回缩/换宽不恐慌且恒已收敛。
        empty.advance_converge(5);
        assert_eq!(empty.converge_next(), 0, "空表推进被夹到 0");
        assert!(empty.is_converged(), "空表视作已收敛");
        empty.rewind_converge(0);
        assert_eq!(empty.converge_next(), 0, "空表回缩仍 0");
        assert!(empty.set_width(10.0), "空表换宽 >0.5px 返回 true");
        assert!(
            (empty.width_px() - 10.0).abs() <= 1e-6,
            "空表换宽仍更新宽度"
        );
        assert_eq!(empty.total_rows(), 0, "mark_edit 对空表保持空表");
        assert!(empty.is_converged(), "空表换宽后仍已收敛");

        // 非恒等段数表：差恰 0.5px 不触发 mark_edit（返回 false、段数/前沿不变、
        // 宽度仍更新）。
        let mut idx = WrapIndex::new();
        idx.rebuild_estimate(&[2, 3, 1, 4]);
        idx.advance_converge(2);
        assert_eq!(idx.converge_next(), 2, "重建后推进到 2");
        assert!(!idx.set_width(0.5), "|0.5−0| 恰为 0.5 不触发 mark_edit");
        assert!(
            (idx.width_px() - 0.5).abs() <= 1e-6,
            "未触发 mark_edit 也更新宽度"
        );
        for (v, &c) in [2usize, 3, 1, 4].iter().enumerate() {
            assert_eq!(idx.segment_count(v), c, "未触发 mark_edit：行 {v} 段数不变");
        }
        assert_eq!(idx.total_rows(), 10, "段数总和不变");
        assert_eq!(idx.segment_of_visual(3), 6, "行 3 首段不变");
        assert_eq!(idx.line_of_seg(2), (1, 0), "段 2 映射不变");
        assert_eq!(idx.converge_next(), 2, "前沿不变");
        // 再差恰 0.5px（0.5→1.0）同样不触发。
        assert!(!idx.set_width(1.0));
        assert!((idx.width_px() - 1.0).abs() <= 1e-6);
        assert_eq!(idx.segment_count(1), 3, "差 0.5px 仍有段数不变");
        // 差 >0.5px：触发 mark_edit → 所有行段数重置为 1、前沿归零、宽度更新。
        assert!(idx.set_width(1.75), "|1.75−1.0| = 0.75 > 0.5 触发 mark_edit");
        assert!(
            (idx.width_px() - 1.75).abs() <= 1e-6,
            "触发 mark_edit 也更新宽度"
        );
        assert_eq!(idx.total_rows(), 4, "4 行 × 1 段");
        for v in 0..4 {
            assert_eq!(idx.segment_count(v), 1, "mark_edit 后行 {v} 重置 1 段");
            assert_eq!(idx.segment_of_visual(v), v, "恒等首段");
            assert_eq!(idx.line_of_seg(v), (v, 0), "恒等段映射");
        }
        assert_eq!(idx.converge_next(), 0, "mark_edit 前沿归零");
        assert!(!idx.is_converged(), "4 行前沿 0 未收敛");

        // advance_converge / rewind_converge 越界与 is_converged（含恰好到末尾）。
        idx.advance_converge(0);
        assert_eq!(idx.converge_next(), 0);
        assert!(!idx.is_converged(), "前沿 0 < 4 未收敛");
        idx.advance_converge(3);
        assert_eq!(idx.converge_next(), 3, "前沿 3 未越界");
        assert!(!idx.is_converged(), "前沿 3 < 4 未收敛");
        idx.advance_converge(4);
        assert_eq!(idx.converge_next(), 4, "前沿恰到末尾 4");
        assert!(idx.is_converged(), "前沿 == 行数即收敛");
        idx.advance_converge(99);
        assert_eq!(idx.converge_next(), 4, "越界推进夹到行数");
        assert!(idx.is_converged(), "越界推进后已收敛");
        idx.rewind_converge(2);
        assert_eq!(idx.converge_next(), 2, "回缩到 2");
        assert!(!idx.is_converged(), "回缩后未收敛");
        idx.rewind_converge(2);
        assert_eq!(idx.converge_next(), 2, "回缩幂等");
        idx.rewind_converge(99);
        assert_eq!(idx.converge_next(), 2, "回缩到更大值不回退前沿");
        idx.advance_converge(4);
        idx.rewind_converge(4);
        assert_eq!(idx.converge_next(), 4, "回缩到末尾保持收敛");
        assert!(idx.is_converged(), "回缩到末尾仍收敛");

        // ---- 随机模型对拍：6 seed × 64 步，独立 oracle 维护 counts/width/converge ----
        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                self.0
            }
            fn below(&mut self, n: usize) -> usize {
                (self.next() >> 33) as usize % n
            }
        }

        fn check(
            idx: &WrapIndex,
            rows: usize,
            counts: &[usize],
            width: f32,
            cn: usize,
            seed: u64,
            step: usize,
            op: &str,
            trace: &[String],
        ) {
            let ctx = || {
                format!(
                    "seed=0x{seed:016X} step={step} op={op}\n最近轨迹:\n{}",
                    trace.join("\n")
                )
            };
            assert!(
                (idx.width_px() - width).abs() <= 1e-6,
                "width_px 不符：got {} oracle {}\n{}",
                idx.width_px(),
                width,
                ctx()
            );
            let total: usize = counts.iter().sum();
            assert_eq!(idx.total_rows(), total, "total_rows 不符\n{}", ctx());
            for v in 0..=rows + 2 {
                let cv = v.min(rows - 1);
                let expected_count = counts[cv];
                let expected_start: usize = counts[..cv].iter().sum();
                assert_eq!(
                    idx.segment_count(v),
                    expected_count,
                    "segment_count({v}) 不符\n{}",
                    ctx()
                );
                assert_eq!(
                    idx.segment_of_visual(v),
                    expected_start,
                    "segment_of_visual({v}) 不符\n{}",
                    ctx()
                );
            }
            for seg in 0..=total + 2 {
                let clamped = seg.min(total - 1);
                let expected = {
                    let mut acc = 0usize;
                    let mut found = None;
                    for (v, &c) in counts.iter().enumerate() {
                        if clamped < acc + c {
                            found = Some((v, clamped - acc));
                            break;
                        }
                        acc += c;
                    }
                    found.expect("oracle: clamped seg 必落入某行")
                };
                assert_eq!(
                    idx.line_of_seg(seg),
                    expected,
                    "line_of_seg({seg}) 不符\n{}",
                    ctx()
                );
            }
            assert_eq!(
                idx.converge_next(),
                cn.min(rows),
                "converge_next 不符\n{}",
                ctx()
            );
            assert_eq!(
                idx.is_converged(),
                cn >= rows,
                "is_converged 不符\n{}",
                ctx()
            );
        }

        const SEEDS: [u64; 6] = [
            0x9E37_79B9_7F4A_7C15,
            0x1234_5678_9ABC_DEF1,
            0xDEAD_BEEF_CAFE_F00D,
            0x0BAD_F00D_DEAD_BEEF,
            0xAAAA_5555_CCCC_3333,
            0x0123_4567_89AB_CDEF,
        ];
        // 全部为 0.25 的整数倍：f32 精确表示，使 0.5px 阈值判定无舍入歧义。
        const WIDTH_DELTAS: [f32; 8] =
            [-1.5, -0.5, -0.25, 0.0, 0.25, 0.5, 1.5, 2.0];

        for &seed in &SEEDS {
            let mut rng = Lcg(seed);
            let rows = rng.below(24) + 1; // 1..=24
            let mut counts = Vec::with_capacity(rows);
            for _ in 0..rows {
                counts.push(rng.below(6) + 1); // 1..=6
            }
            let mut idx = WrapIndex::new();
            idx.rebuild_estimate(&counts);
            let mut width = 0.0f32;
            let mut cn = 0usize;
            let mut trace: Vec<String> = Vec::new();
            for step in 0..64 {
                let kind = rng.below(8);
                let op = match kind {
                    0..=2 => {
                        let old_w = width;
                        let delta = WIDTH_DELTAS[rng.below(WIDTH_DELTAS.len())];
                        let new_w = old_w + delta;
                        let expected_changed = (new_w - old_w).abs() > 0.5;
                        let got = idx.set_width(new_w);
                        assert_eq!(
                            got,
                            expected_changed,
                            "set_width 返回值不符：old={old_w} new={new_w} delta={delta}\n最近轨迹:\n{}",
                            trace.join("\n")
                        );
                        width = new_w;
                        if expected_changed {
                            counts.fill(1);
                            cn = 0;
                        }
                        format!("set_width(old={old_w}, new={new_w}, delta={delta})")
                    }
                    3 | 4 => {
                        let upto = rng.below(rows + 4); // 含 >rows 越界
                        idx.advance_converge(upto);
                        cn = upto.min(rows);
                        format!("advance_converge({upto})")
                    }
                    5 | 6 => {
                        let to = rng.below(rows + 4); // 含 >rows 越界
                        idx.rewind_converge(to);
                        cn = cn.min(to);
                        format!("rewind_converge({to})")
                    }
                    _ => {
                        let mut estimates = Vec::with_capacity(rows);
                        for _ in 0..rows {
                            estimates.push(rng.below(6) + 1); // 1..=6
                        }
                        idx.rebuild_estimate(&estimates);
                        counts = estimates;
                        cn = 0;
                        format!("rebuild_estimate({counts:?})")
                    }
                };
                trace.push(format!(
                    "step={step} {op} -> width={width} cn={cn} counts={counts:?}"
                ));
                if trace.len() > 12 {
                    trace.remove(0);
                }
                check(&idx, rows, &counts, width, cn, seed, step, &op, &trace);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 性能/几何探针（`#[ignore]`，measure-only；K27 可复跑、入仓）。
// ---------------------------------------------------------------------------
#[cfg(test)]
mod probe_tests {
    use super::*;
    use std::hint::black_box;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use gpui::{Hsla, NoopTextSystem, TextRun, font, px};

    /// 探针字号：与仓内 editor/wysiwyg 测试同源的等宽 16px 姿势。
    const TEST_FONT_SIZE: f32 = 16.0;

    /// 每字符像素宽：NoopTextSystem `advance('m') = 600/1000 em` → 16 × 600 / 1000 = 9.6px。
    const CHAR_PX: f32 = TEST_FONT_SIZE * 600.0 / 1000.0;

    /// D1 窄窗约 40ch 的 wrap 宽度（px）。
    const WRAP_W: f32 = 40.0 * CHAR_PX;

    /// 合成目标字节长 ≈ `target_len` 的「空格分词 ASCII 行」（断行候选充分）。
    /// `seed` 决定词汇序列 → 不同行文本不同（绕开按文本哈希的行布局缓存，测的是冷路径）。
    fn ascii_line(target_len: usize, seed: u64) -> String {
        const WORDS: [&str; 8] = ["value", "return", "some", "fn", "call", "let", "arg", "map"];
        let mut s = String::with_capacity(target_len + 8);
        let mut w = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        while s.len() < target_len {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(WORDS[(w % 8) as usize]);
            w = w
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
        }
        s
    }

    /// 30000 行夹具：30% 长行（≈200ch 空格分词）+ 70% 中行（40-80ch）。
    fn build_doc(lines: usize) -> Vec<String> {
        (0..lines)
            .map(|i| {
                let len = if i % 10 < 3 { 200 } else { 40 + (i % 41) };
                ascii_line(len, i as u64)
            })
            .collect()
    }

    /// 单行整行为一个 TextRun（对齐生产 `row_layout` 单 run 姿势）。
    fn run_for(line: &str) -> TextRun {
        TextRun {
            len: line.len(),
            font: font("monospace"),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    /// shape 一行，返回可视段数 = `wrap_boundaries() + 1`（D2 事实源）。
    fn shape_line(ts: &WindowTextSystem, line: &str, wrap_w: Option<f32>) -> usize {
        let run = run_for(line);
        let wrapped = ts
            .shape_text(
                line.into(),
                px(TEST_FONT_SIZE),
                std::slice::from_ref(&run),
                wrap_w.map(px),
                None,
            )
            .unwrap();
        let mut segs = 0usize;
        for wl in wrapped.iter() {
            segs += wl.wrap_boundaries().len() + 1;
        }
        black_box(segs)
    }

    /// 一次性 shape 全部行（wrap_w 决定是否断行），返回（耗时, 累计可视段数）。
    fn shape_all(
        ts: &WindowTextSystem,
        lines: &[String],
        wrap_w: Option<f32>,
    ) -> (Duration, usize) {
        let t0 = Instant::now();
        let mut segs = 0usize;
        for line in lines {
            segs += shape_line(ts, line, wrap_w);
        }
        (t0.elapsed(), segs)
    }

    /// wrap=false 基线（1 逻辑行 = 1 段，无 shape）：纯计数的索引维护成本。
    fn baseline_segments(lines: usize) -> Duration {
        let mut c = 0usize;
        let t0 = Instant::now();
        for _ in 0..lines {
            c += 1;
        }
        black_box(c);
        t0.elapsed()
    }

    /// 空推字库 → 字库代次 +1 → 行布局两帧缓存失活（保证下一轮全冷，K101 同窗 A/B 姿势）。
    fn flush_caches(ts: &WindowTextSystem) {
        ts.add_fonts(Vec::new()).expect("Noop add_fonts 恒 Ok");
    }

    /// 探针 1：段索引维护三策略墙钟（D8a/b/c）—— 主探针。
    #[test]
    #[ignore]
    fn wrap_probe_segment_index_wallclock() {
        const N: usize = 30_000; // 逻辑行
        const WIN: usize = 50; // 可见窗 ~50 行
        const ROUNDS: usize = 3; // 同窗多轮取中位

        let ts = WindowTextSystem::new(Arc::new(gpui::TextSystem::new(Arc::new(
            NoopTextSystem::new(),
        ))));
        let doc = build_doc(N);

        // 预热：出掉 resolve_font / 一次性锁的冷启动，不计入测量。
        for line in doc.iter().take(200) {
            black_box(shape_line(&ts, line, Some(WRAP_W)));
        }

        // ---- (a) 全量 shape（toggle 一次全量重算 / 后台全量修正的整档预算）----
        let mut a_times = Vec::new();
        let mut a_total_segs = 0usize;
        for _ in 0..ROUNDS {
            flush_caches(&ts);
            let (t, segs) = shape_all(&ts, &doc, Some(WRAP_W));
            a_times.push(t);
            a_total_segs = segs;
        }
        // ---- 基线（wrap=false，1 行/段 无 shape）----
        let mut base_times = Vec::new();
        for _ in 0..ROUNDS {
            base_times.push(baseline_segments(N));
        }

        // ---- (b) 可见窗 ~50 行 shape（每帧只物化窗口内段的最坏成本）----
        // 冷：本帧 50 行全部全新（如整窗滑入新区）…… 热：同帧再 shape 同 50 行（缓存命中 → R6 滚动零重排）。
        flush_caches(&ts);
        let t_bcold = {
            let t0 = Instant::now();
            for line in doc.iter().take(WIN) {
                black_box(shape_line(&ts, line, Some(WRAP_W)));
            }
            t0.elapsed()
        };
        let t_bhot = {
            let t0 = Instant::now();
            for line in doc.iter().take(WIN) {
                black_box(shape_line(&ts, line, Some(WRAP_W)));
            }
            t0.elapsed()
        };
        // 滚动模拟：窗口 50 行每帧下滑 25 行（半窗），两帧缓存承载旧 25 行 → 每帧只 25 行冷。
        flush_caches(&ts);
        let mut scroll_total = Duration::ZERO;
        let mut off = 0usize;
        for _ in 0..30 {
            let t0 = Instant::now();
            for line in &doc[off..off + WIN] {
                black_box(shape_line(&ts, line, Some(WRAP_W)));
            }
            scroll_total += t0.elapsed();
            off += 25;
        }
        let t_bscroll = scroll_total / 30;

        // ---- (c) 后台修正摊平：分配 T 全量 到 N 帧、每帧预算 B，收敛需多少帧/秒 ----
        let a_med_ms = median_ms(&a_times);
        let base_med_ms = median_ms(&base_times);
        let b_cold_ms = ms(&t_bcold);
        let b_hot_ms = ms(&t_bhot);
        let b_scroll_ms = ms(&t_bscroll);
        // 帧预算取「可见窗冷 shape」自身量级（后台修正不抢主线程交互预算的参考刻度）。
        let budget_ms = b_cold_ms.max(0.5);
        let frames_needed = (a_med_ms / budget_ms).ceil();
        let settle_s = frames_needed / 60.0;

        println!();
        println!("==== A1 WordWrap 段索引 · 探针 1（debug 口径，同窗 {ROUNDS} 轮取中位）====");
        println!(
            "夹具：{N} 逻辑行（30%×200ch + 70%×40-80ch，空格分词）；窄窗 wrap≈40ch = {WRAP_W}px；\
            \n      NoopTextSystem 16px，每字符 {CHAR_PX}px；全部行形状走 `shape_text(Some(wrap_px))`（冷路径）"
        );
        let segs_str = format!("{a_total_segs} 段（可视行）");
        println!("wrap=true 全量总段数：{segs_str}");
        println!(
            "---------------------------------------------------------------------------------"
        );
        println!(
            "策略 (a) 全量 shape（toggle 一次 / 后台全量修正整档预算）：中位 {a_med_ms:.2} ms"
        );
        println!(
            "        （原始轮数 ms：[{}]）",
            a_times
                .iter()
                .map(|d| format!("{:.2}", ms_of(d)))
                .collect::<Vec<_>>()
                .join(", ")
        );
        println!(
            "策略 (b) 可见窗 shape：冷 {WIN} 行 = {b_cold_ms:.3} ms（最坏整窗翻新）；\
            \n        同帧热复排 {WIN} 行 = {b_hot_ms:.4} ms（缓存命中≈0，R6 零重排）；\
            \n        滚动模拟（半窗 25 新/帧）={b_scroll_ms:.3} ms/帧"
        );
        println!(
            "策略 (c) 后台修正摊平：全量 {a_med_ms:.1} ms ÷ 每帧预算 {budget_ms:.1} ms → \
            \n        需 {frames_needed} 帧 ≈ {settle_s:.1} s（@60fps）收敛"
        );
        println!(
            "基线（wrap=false，1 行/段、无 shape）：{N} 段 = {base_med_ms:.4} ms（纯计数簿记）"
        );
        println!(
            "---------------------------------------------------------------------------------"
        );
        println!(
            "速算：全量 ≈ {:.1} ms；每帧可见窗冷 shape ≈ {:.2} ms（@{:.0}fps 约占 {:.1}% 帧预算）；\
            \n      后台修正全档收敛 ≈ {settle_s:.1} s",
            a_med_ms,
            b_cold_ms,
            60.0,
            b_cold_ms * 100.0 / 16.7
        );

        // 断言（弱性护栏）：夹具确实产出了「折行翻倍」的段数（防止夹具退化、量不出东西）。
        assert!(
            a_total_segs >= N + N / 4,
            "夹具应产出可感知的额外可视段（wrap 生效），实得 {a_total_segs}"
        );
        assert!(a_med_ms > 1.0, "夹具规模须使全量 shape 至少 ~1ms 才可测");
    }

    /// 探针 2：极端——单行 2000ch 连续不可断 token（溢出兜底 / 强制断行场景）。
    #[test]
    #[ignore]
    fn wrap_probe_extreme_long_unbreakable() {
        const EXTREME_LEN: usize = 2000;
        const ROUNDS: usize = 3;

        let ts = WindowTextSystem::new(Arc::new(gpui::TextSystem::new(Arc::new(
            NoopTextSystem::new(),
        ))));
        let unbreakable = "a".repeat(EXTREME_LEN); // 无空格 → 每个 wrap 宽处强制断
        let breakable = ascii_line(EXTREME_LEN, 42); // 同长但可断 → 正常词断

        // 预热 1 次（resolve_font / 一次性初始化不计入）。
        black_box(shape_line(&ts, &unbreakable, Some(WRAP_W)));

        let (mut t_un, mut t_br, mut seg_un, mut seg_br) = (Vec::new(), Vec::new(), 0usize, 0usize);
        for _ in 0..ROUNDS {
            flush_caches(&ts);
            let t0 = Instant::now();
            seg_un = shape_line(&ts, &unbreakable, Some(WRAP_W));
            t_un.push(t0.elapsed());
            flush_caches(&ts);
            let t0 = Instant::now();
            seg_br = shape_line(&ts, &breakable, Some(WRAP_W));
            t_br.push(t0.elapsed());
        }

        println!();
        println!(
            "==== A1 WordWrap 段索引 · 探针 2（debug 口径，{ROUNDS} 轮中位）：单行 {EXTREME_LEN}ch 极端 ===="
        );
        println!(
            "不可断 token（连续 'a'）：{seg_un} 段，shape 中位 {:.3} ms（强制逐 ~{:.0}ch 断）",
            median_ms(&t_un),
            WRAP_W / CHAR_PX
        );
        println!(
            "同长可断行（空格分词）：{seg_br} 段，shape 中位 {:.3} ms（词断，段数相近）",
            median_ms(&t_br)
        );

        // 护栏：不可断行必须产出「按 wrap 宽强制断」产生的多段（防形状退化）。
        let expected_min = EXTREME_LEN / (WRAP_W / CHAR_PX) as usize;
        assert!(
            seg_un >= expected_min,
            "2000ch 不可断行须至少 {expected_min} 段（强制断行兜底），实得 {seg_un}"
        );
    }

    // ---------------------------------------------------------------------------
    // 时间收敛小工具（中位）。
    // ---------------------------------------------------------------------------
    fn ms(d: &Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }
    fn ms_of(d: &Duration) -> f64 {
        ms(d)
    }
    fn median_ms(v: &[Duration]) -> f64 {
        let mut v: Vec<f64> = v.iter().map(ms_of).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v[v.len() / 2]
    }
}
