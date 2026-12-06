//! 阅读面 Sticky Scroll（设计 A2，WyEditor 元素树路径·连续滚动档）的**纯函数核心**：
//! 标题章节区间派生、祖先链查询（段树）与条数上限。域 = **块下标**（`block_top`
//! 单调 → 段树成立），`top` = 视口内容顶所在块下标。
//!
//! 标题来源在宿主（`WyEditor::toc_entries()`，按 `content_gen` 缓存）；章节区间 =
//! 标题 H 的 section-end 块 =「下一个 level ≤ H.level 的标题块 − 1」（夹到文档末块）。
//! 祖先链语义 = editor `CodeEditor::ancestor_chain`（Monaco `StickyScrollState.Find` /
//! `GetCandidateStickyLinesIntersecting` 直移植，见 `crates/editor/src/view/mod.rs:1040-1083`
//! 与 `build_ancestor_index` `mod.rs:987-1001`）**同式复刻**（editor 该两函数为
//! `pub(crate)`，阅读面在独立 crate 无法复用，按字节同口经复刻并附出处）；域从
//! 「逻辑行」换成「块下标」，其余逐字一致。

use std::ops::Range;

/// 一条 Sticky 钉头行（band 渲染 + 点击跳回用）：`src_line` = 点击跳转目标（侧边栏
/// TOC 同款入口 `scroll_to_line`），`level` = 标题级（1..=6，band 按级缩进），
/// `text` = cleaned 标题文本（`toc_entries` 同款取字）。
#[derive(Clone, Debug)]
pub struct StickyRow {
    pub src_line: usize,
    pub level: u8,
    pub text: gpui::SharedString,
}

/// Sticky band 行高（px）= 固定 `f(font_size)` 派生（决策 D5）：阅读面行高不统一
/// （标题/正文/代码各异），band 用等高便于链高叠加（`sticky_px = 链长 × row_h`）与
/// 条数上限计算。系数见 [`crate::markdown::MD_STICKY_ROW_H_COEFF`]。
#[inline]
pub fn sticky_row_h(font_size_px: f32) -> f32 {
    font_size_px * config::markdown::MD_STICKY_ROW_H_COEFF
}

/// 由标题块下标 + 级别表派生每标题的**章节块区间** `(start_block, end_block)`：
/// 标题 H 的 section 覆盖 `[start, end)`（**end 为开区间** = 下一个 `level ≤ H.level`
/// 的标题块下标；对应「section 末块 = 该标题块 − 1」的闭段，闭段 +1 即本开区间，与
/// editor `ancestor_chain` 的严格 `start < top < end` 谓词一致；最后一个标题夹到
/// `block_count`）。`blocks` 按块序严格递增、与 `levels` 同长；`block_count` = 全篇块数。
/// 用「递减栈」从右往左求每个标题右侧「最近且 level ≤ 当前」的标题（A3 的层级
/// 递减栈同族逻辑；栈顶维护「level 递增」候选，越界即弹开）。
pub fn md_section_ranges(
    blocks: &[usize],
    levels: &[u8],
    block_count: usize,
) -> Vec<Range<usize>> {
    let n = blocks.len().min(levels.len());
    if n == 0 || block_count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n);
    // 单调递减栈（存下标）：从右往左，栈顶 = 当前可作「最近且 level≤当前」的候选。
    let mut stack: Vec<usize> = Vec::with_capacity(n);
    for i in (0..n).rev() {
        while let Some(&top) = stack.last() {
            if levels[top] <= levels[i] {
                break;
            }
            stack.pop();
        }
        let end = match stack.last() {
            Some(&j) => blocks[j],
            None => block_count,
        };
        out.push(blocks[i]..end.clamp(blocks[i], block_count));
        stack.push(i);
    }
    out.reverse();
    out
}

/// 祖先链查询用的 `end` 段树索引（iterative segment tree，**range-max**）：
/// `out.0` = 树数组（`size` 个叶子、`2*size` 槽，槽 0 弃置），`out.1` = 叶子数
/// （扩至 2 的幂；`0` = 空树）。供 [`ancestor_chain`] 的「首个 end>top」查询——把
/// 每帧祖先链从 O(起始 < top 的标题数) 退化为 O(log + 被钉数)。
///
/// **出处**：editor `crates/editor/src/view/mod.rs:987-1001` `build_ancestor_index`
/// 原样复刻（字节同口经；editor 为 `pub(crate)` 无法复用）。
pub fn build_ancestor_index(headers: &[Range<usize>]) -> (Vec<usize>, usize) {
    let n = headers.len();
    if n == 0 {
        return (Vec::new(), 0);
    }
    let size = n.next_power_of_two();
    let mut tree = vec![0usize; 2 * size];
    for (i, r) in headers.iter().enumerate() {
        tree[size + i] = r.end;
    }
    for i in (1..size).rev() {
        tree[i] = tree[2 * i].max(tree[2 * i + 1]);
    }
    (tree, size)
}

/// 在 [`build_ancestor_index`] 的段树上求 `[from, hi)` 内**首个**（最左）
/// `end > top` 的下标；无 → `None`。每查询 O(log N)。`hi` = 上界（不含；
/// 调用方传「start < top」的 `partition_point` 下标 p）。
/// **出处**：editor `crates/editor/src/view/mod.rs:1003-1038` `seg_first_gt` 原样复刻。
fn seg_first_gt(tree: &[usize], size: usize, hi: usize, from: usize, top: usize) -> Option<usize> {
    if from >= hi || hi == 0 || top == usize::MAX {
        return None;
    }
    fn walk(
        tree: &[usize],
        top: usize,
        from: usize,
        hi: usize,
        node: usize,
        nl: usize,
        nr: usize,
    ) -> Option<usize> {
        if nr <= from || nl >= hi || tree[node] <= top {
            return None;
        }
        if nl + 1 == nr {
            return Some(nl);
        }
        let mid = (nl + nr) / 2;
        if let Some(i) = walk(tree, top, from, hi, 2 * node, nl, mid) {
            return Some(i);
        }
        walk(tree, top, from, hi, 2 * node + 1, mid, nr)
    }
    walk(tree, top, from, hi, 1, 0, size)
}

/// 纯函数（editor `CodeEditor::ancestor_chain` 同式复刻，域 = 块下标）：给定按
/// `start` 升序、同 start 已去重的标题章节区间表（配 [`build_ancestor_index`] 的
/// `end` 段树索引），求 `top` 处的**祖先链**——全部满足 `start < top < end` 的章节，
/// **外层 → 内层**（start 升序，嵌套章节 start 必大于其祖先），长度截断到 `max_lines`
/// （**保留外层、去掉更深层**，与 Monaco 逐条外层先加、到上限 break 一致）。无 → 空。
///
/// 实现：`partition_point` 定 `start < top` 的前缀上界，再借 `end` 段树 O(log) 逐条
/// 定位「首个 end > top」章节（最左 = 最外层），收集 `max_lines` 条即停；边界
/// `start == top` / `end == top` 不入选。
///
/// **出处**：editor `crates/editor/src/view/mod.rs:1040-1083` `ancestor_chain` 原样复刻
/// （链机器 `headers`/`end_tree`/`seg_size` 由宿主按 `content_gen` 缓存投喂）。
pub fn ancestor_chain(
    headers: &[Range<usize>],
    end_tree: &[usize],
    seg_size: usize,
    top: usize,
    max_lines: usize,
) -> Vec<usize> {
    if headers.is_empty() || top == 0 || max_lines == 0 {
        return Vec::new();
    }
    let p = headers.partition_point(|r| r.start < top);
    if p == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    let mut last = usize::MAX;
    while out.len() < max_lines {
        match seg_first_gt(end_tree, seg_size, p, from, top) {
            Some(idx) => {
                let start = headers[idx].start;
                // 相邻同 start（异常输入兜底；生产已去重）只取一份。
                if start != last {
                    out.push(start);
                    last = start;
                }
                from = idx + 1;
            }
            None => break,
        }
    }
    out
}

/// Sticky 链条的**条数上限** = `min(config::layout::STICKY_SCROLL_MAX_LINES(夹 1..=20),
/// 视口高 25% 圈整行数)`（Monaco `stickyScroll.maxLineCount` × `OnResize` 同款：
/// `round(视口高/行高×0.25)`）。无钉头 / Sticky 关闭 → 调用方不调。
/// **出处**：editor `crates/editor/src/view/mod.rs:1085-1094` `sticky_cap` 原样复刻。
pub fn sticky_cap(view_h: f32, row_h: f32) -> usize {
    let lh = row_h.max(1.);
    let pct_lines = ((view_h / lh) * 0.25).round().max(1.0) as usize;
    config::layout::STICKY_SCROLL_MAX_LINES.clamp(1, 20).min(pct_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 章节区间派生：嵌套标题 → 各标题 section 覆盖到「下一个同/外级标题块」前（开区间）。
    #[test]
    fn md_section_ranges_nested_titles() {
        // 块序：0=h1a 1..3=h1a 体；4=h2 5..8=h2 体；9=h3 10=h3 体；11=h1b 12..=末块(15)
        let blocks = vec![0usize, 4, 9, 11];
        let levels = vec![1u8, 2, 3, 1];
        let ranges = md_section_ranges(&blocks, &levels, 16);
        assert_eq!(
            ranges,
            vec![0..11, 4..11, 9..11, 11..16],
            "h2/h3 的 section 均终止于下一个同/外级标题块（h3 体块 10 仍在 h2 区内）；h1b 终止于文档末"
        );
    }

    /// 章节区间派生：相邻无 folding 内容时 section 仍含标题块自身（`end` 开区间 = 下个标题块）。
    #[test]
    fn md_section_ranges_adjacent_headings() {
        let blocks = vec![0usize, 1, 2];
        let levels = vec![1u8, 2, 3];
        let ranges = md_section_ranges(&blocks, &levels, 3);
        assert_eq!(ranges, vec![0..3, 1..3, 2..3], "h1 覆盖 h2/h3，h3 覆盖自身");
        // top 落在 h2 块（top=1）：h1 仍钉（0<1<3），h2 自身不钉（start==top）。
        let (tree, size) = build_ancestor_index(&ranges);
        assert_eq!(
            ancestor_chain(&ranges, &tree, size, 1, 5),
            vec![0],
            "顶层标题在外、被钉标题 block 本身不钉"
        );
    }

    /// 纯函数判别式：外层→内层、start<top<end（top 恰=标题块不钉）、截断保留外层、
    /// 空区间表 / top=0 / 文档底 / 越界 → 空链。
    #[test]
    fn ancestor_chain_pure_discriminants() {
        let headers: Vec<Range<usize>> = vec![0..11, 4..11, 9..11, 11..16];
        let (tree, size) = build_ancestor_index(&headers);
        // top 落在 h2 区（块 6）：h1a + h2；h3（start=9）不满足 start<top 不入选。
        assert_eq!(
            ancestor_chain(&headers, &tree, size, 6, 5),
            vec![0, 4],
            "外层→内层，未开始标题不入选"
        );
        // top 恰 = h2 块（4）：start<top 不成立 → h2 不钉，其外层 h1a 仍钉。
        assert_eq!(
            ancestor_chain(&headers, &tree, size, 4, 5),
            vec![0],
            "top 恰=标题块 → 该标题不钉、外层仍钉"
        );
        // top 落到 h3 **体**内（块 10）：h1a/h2/h3 全钉（端开区间 11 含之）。
        assert_eq!(
            ancestor_chain(&headers, &tree, size, 10, 5),
            vec![0, 4, 9],
            "进入下级标题 → 全链替换/叠加（h1a→h2→h3）"
        );
        // 截断保留外层：cap=2 → [0, 4]，去掉更深 h3。
        assert_eq!(
            ancestor_chain(&headers, &tree, size, 10, 2),
            vec![0, 4],
            "截断保留外层、去掉更深层"
        );
        // 空区间表 / top=0 / cap=0 → 空链。
        let (et, sz) = build_ancestor_index(&[]);
        assert_eq!(ancestor_chain(&[], &et, sz, 6, 5), Vec::<usize>::new());
        assert_eq!(ancestor_chain(&headers, &tree, size, 0, 5), Vec::<usize>::new());
        assert_eq!(ancestor_chain(&headers, &tree, size, 6, 0), Vec::<usize>::new());
        // 文档底（h1b 区）→ 仅 h1b；再往后（越界）→ 空。
        assert_eq!(ancestor_chain(&headers, &tree, size, 12, 5), vec![11], "h1b 区");
        assert_eq!(ancestor_chain(&headers, &tree, size, 16, 5), Vec::<usize>::new());
    }

    /// 段树「首个 end > top」正确性对拍（区间随机小样例 vs 朴素扫）。
    #[test]
    fn seg_first_gt_matches_naive_on_random() {
        use rand_compat::pseudo_rng;
        let mut rng = pseudo_rng(7);
        for _ in 0..200 {
            let n = (rng.rng() % 12) as usize;
            // 确保 start 升序唯一（章节区间表前提）；同 start 去重取一个大 end。
            let mut starts = std::collections::BTreeSet::new();
            while starts.len() < n {
                starts.insert((rng.rng() % 40) as usize);
            }
            let starts: Vec<usize> = starts.into_iter().collect();
            let mut headers: Vec<Range<usize>> = Vec::new();
            for &s in &starts {
                let mut e = s + 1 + (rng.rng() % 20) as usize;
                e = e.max(s + 1);
                headers.push(s..e);
            }
            headers.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
            headers.dedup_by(|a, b| a.start == b.start);
            let (tree, size) = build_ancestor_index(&headers);
            for _ in 0..60 {
                let top = (rng.rng() % 50) as usize;
                let expected: Vec<usize> = headers
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.start < top && top < r.end)
                    .map(|(i, _)| i)
                    .collect();
                let got = ancestor_chain(&headers, &tree, size, top, 50);
                // ancestor_chain 返回 start 值（外层→内层）；expected 是下标 → 转 start。
                let expected_starts: Vec<usize> =
                    expected.iter().map(|&i| headers[i].start).collect();
                assert_eq!(got, expected_starts, "top={top} headers={headers:?}");
            }
        }
    }

    /// 条数上限：视口 25% 与配置上限取小、夹 1..=20。
    #[test]
    fn sticky_cap_bounds() {
        assert_eq!(sticky_cap(800., 8.), 5, "25% 圈整行 ≥ 默认上限 → 取配置上限");
        assert_eq!(sticky_cap(40., 16.), 1, "round(40/16*0.25)=1 → 取 1");
        assert_eq!(sticky_cap(320., 16.), 5, "round(320/16*0.25)=5 → 5");
    }

    /// 行高 = f(font_size)。
    #[test]
    fn sticky_row_h_formula() {
        assert_eq!(sticky_row_h(14.), 14. * config::markdown::MD_STICKY_ROW_H_COEFF);
        assert_eq!(sticky_row_h(20.), 20. * config::markdown::MD_STICKY_ROW_H_COEFF);
    }

    /// 伪随机数（避免引入 rand 依赖）；线性同余即可。
    mod rand_compat {
        pub struct PseudoRng(u64);
        pub fn pseudo_rng(seed: u64) -> PseudoRng {
            PseudoRng(seed)
        }
        impl PseudoRng {
            pub fn rng(&mut self) -> u64 {
                self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                self.0 >> 33
            }
        }
    }
}
