use super::*;

use crate::markdown::parse::BlockMeta;
use crate::markdown::parse::inline_style;
use crate::markdown::parse::recognition;

/// Tab 键的可见缩进单位（H2 修复：不插 `\t`——真机 DirectWrite 把它排成零宽）。
/// 与编辑区 `tab_size=4` 同格（4 个空格），真机 DirectWrite 对空格排正常可见宽；
/// `outdent`/回车对齐逻辑按前导空格处理，4 空格 = 一层缩进，单位一致。
pub(crate) const TAB_INDENT: &str = "    ";

/// 区域所属块的行跨度（含围栏/分隔行）：`block_regions` 按此跨度起点升序。
pub(crate) fn block_region_owner_span(r: &BlockRegion) -> (usize, usize) {
    match r {
        BlockRegion::Code { lo, hi } => (lo.saturating_sub(1), hi.saturating_add(1)),
        BlockRegion::Table { header, dhi, .. } => (*header, *dhi),
    }
}

/// WyEditor 编辑核心 / 撤销重做 / 区域导航 / 光标移动（M2.1 自 mod.rs 拆出）。
impl WyEditor {
    /* ---------- 光标 ↔ 源辅助 ---------- */

    /// 源字节偏移 → (源行, 行内字节偏移)。用 `Doc::line_starts` 二分（O(log n)），
    /// 不再每帧线性扫整篇源文本（7MB 大文档每帧 ~100ms+）。
    /// 函数体与 `markdown_wysiwyg_engine::docutil::row_col` 逐字同义（`self.len()==doc.len()`、
    /// `self.doc` 即 `Doc`），此处仅留薄壳委托，宿主调用点全量保留。
    pub(crate) fn row_col(&self, off: usize) -> (usize, usize) {
        markdown_wysiwyg_engine::docutil::row_col(&self.doc, off)
    }

    /// 源行 → 该行起始字节（O(log n)，`line_starts` 二分）。
    /// 薄壳委托 `markdown_wysiwyg_engine::docutil::line_start`（类型逐字一致，无需换算）。
    pub(crate) fn line_start(&self, line: usize) -> usize {
        markdown_wysiwyg_engine::docutil::line_start(&self.doc, line)
    }

    /// 源行 → 行尾字节（不含换行符；`line_starts[line+1]-1` = 行尾 `\n` 位置）。
    /// 末行（无换行）返回内容尾。`CRLF` 下返回 `\n`（含 `\r`，与原文语义一致）。
    /// 薄壳委托 `markdown_wysiwyg_engine::docutil::line_end`（类型逐字一致，无需换算）。
    pub(crate) fn line_end(&self, line: usize) -> usize {
        markdown_wysiwyg_engine::docutil::line_end(&self.doc, line)
    }

    /// 该行的粗略 `RowKind`（行首启发，实体内部导航用；渲染以 `DocRow` 为准）。
    fn kind_for_line(&self, line: usize) -> crate::markdown::parse::RowKind {
        use crate::markdown::parse::RowKind;
        let start = self.line_start(line);
        let end = self.line_end(line);
        let raw = self.doc.slice_str(start..end);
        let t = raw.trim_start();
        if t.is_empty() {
            RowKind::Blank
        } else if t.starts_with("```") {
            RowKind::Code
        } else if t.starts_with('|') {
            RowKind::Table
        } else if t.starts_with('#') {
            RowKind::Heading(t.chars().take_while(|c| *c == '#').count() as u8)
        } else if t.starts_with("![") {
            RowKind::Image
        } else if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
            RowKind::Bullet
        } else if t == "---" || t == "***" || t == "___" {
            RowKind::Rule
        } else if t.starts_with('>') {
            RowKind::Quote
        } else {
            RowKind::Paragraph
        }
    }

    /// 该行「可编辑段」的源局部区间 `(lo, hi)`：`lo` = 正文源偏移，`hi` = 行尾。
    /// 非文本行 → `None`（只读/不可编辑）。代码内容行 / 表格表头与数据行整行可编辑
    /// （围栏标记行 / 表格分隔行仍 `None`）。独立图片行 → alt（`![` 之后到 `](` 之前）。
    fn editable_segment(&self, line: usize) -> Option<(usize, usize)> {
        let start = self.line_start(line);
        let end = self.line_end(line);
        if end <= start {
            return None;
        }
        if self.in_block_content(line) {
            return Some((0, end - start));
        }
        let raw = self.doc.slice_str(start..end);
        // 独立图片行：可编辑段 = alt（`![` 之后到 `](` 之前），题注行可编辑。
        if self.kind_for_line(line) == crate::markdown::parse::RowKind::Image {
            return self.image_alt_segment(line);
        }
        let seg = crate::markdown::parse::text_segment(&raw, self.kind_for_line(line))?;
        Some((seg.0, raw.len()))
    }

    /// 独立图片行的可编辑段（源局部区间，相对行首）：alt 内容 `[lo, hi)`。
    /// 非图片行 / 解析失败 → `None`。与 `DocRow.byte_map`（图片题注映射）同构。
    fn image_alt_segment(&self, line: usize) -> Option<(usize, usize)> {
        if self.kind_for_line(line) != crate::markdown::parse::RowKind::Image {
            return None;
        }
        let start = self.line_start(line);
        let end = self.line_end(line);
        if end <= start {
            return None;
        }
        let raw = self.doc.slice_str(start..end);
        let lead = raw.len() - raw.trim_start().len();
        let r = crate::markdown::parse::parse_ref(raw.trim_start())?;
        let lo = lead + 2;
        Some((lo, lo + r.alt.len()))
    }

    /* ---------- 可编辑块区域（代码/表格 + 围栏行判定） ---------- */

    /// 从块索引重建每个可编辑块区域（代码内容行 / 表格表头+数据行）。文本变更后调用。
    /// 结构编辑后**派生区域行号平移**（B3 增量，替代整篇 `inline_style::math_regions`/
    /// `alert_regions`/`heading_fold_regions` 重扫）：编辑线**之上**（`end <= edit_line`）
    /// 区域完全不变；**之下**（`start > edit_line`）整体平移 `Δ`（source 内容未变，保留）。
    /// （M5-B3-1 子项 4）标题折叠体与数学/警报区域同规则平移——`heading_fold_bodies` 已在
    /// `derived` 内维护（编辑线之上不变、之下平移；编辑线落在体**内** → 内容/边界变了，
    /// 无法纯平移）。若派生未缓存、或任一区域/折叠体**跨过**编辑线 → 返回 `false`，
    /// 调用方回退整篇重建（`regions_ver++`，`derived()` 懒重建并重扫标题折叠）。
    /// Cut-1a：跨行删除/合并（`removed_nl > 0`）不再一刀切回退整建，而是显式判定
    /// ——删除的每个 `\n` 都把一行（`[edit_line+1, edit_line+removed_nl]`）整体并进上一
    /// 行；这些行的**起始标记**若是某区域的开界（`$$` 围栏 / 整行 `$$…$$` / `> [!]`
    /// 警报 / 折叠标题），一旦被前文前缀破坏，区域即被吞并/改界，纯行号平移会留下
    /// 陈旧区域 → 才回退整建。纯文本合并（无任何区域）与远离区域边界的合并直接平移，
    /// 省掉整篇 `derived()` 重建 + `text_shared()` 物化 + `fold_plan` 整建（~16ms@6MB）。
    /// `removed_nl` 为 0（纯插入）时区间为空 → 与旧行为一致。返回 `(ok, changed)`：
    /// `ok=false` 回退整建；`ok=true` 表示成功（纯平移或局部重扫回填），`changed=true`
    /// 表示局部重扫改动了区域内容/几何（`fold_plan` deltas 须整建，见调用方）。
    fn shift_derived_after_edit(
        &mut self,
        edit_line: usize,
        line_delta: i64,
        removed_nl: usize,
    ) -> (bool, bool) {
        let rd = self.rd.borrow_mut();
        let cached = rd.derived.borrow_mut();
        let Some((_, rc)) = cached.as_ref() else {
            return (false, false);
        };
        let mut d = rc.borrow_mut();
        // 被删除换行吸收的行区间（起始边界直接落在其中 → 区域有被吞并风险）。
        let abs_starts = edit_line + 1..=edit_line + removed_nl;
        // Cut-1a：某区域**起始行**落在被吸收行区间 → 起始标记可能被合并吞掉 → 结构被
        // 破坏、无法局部重扫证明 → 回退整建（保持既有判定）。
        if d.math_regions
            .iter()
            .any(|r| abs_starts.contains(&r.range.start))
            || d.alert_fold_regions
                .iter()
                .any(|(r, _)| abs_starts.contains(&r.start))
            || d.heading_fold_bodies
                .iter()
                .any(|r| abs_starts.contains(&r.start))
        {
            return (false, false);
        }
        // M5-B3-1 增补：编辑线落在既有区域**内部**时，旧实现一律整篇重建（`regions_ver++`
        // → `derived()` 全篇 `text_shared()` 物化 + 三表 O(N) 重扫，~17ms@6MB/键）。改为
        // 尝试「局部重扫回填」——能证明区域边界不受编辑影响就就地更新被编辑区域、尾部照
        // 旧平移；任一张表无法证明 → 返回 false → 调用方回退整建（旧语义原样保留）。
        let (ok, changed) =
            self.try_local_rescan_inside_regions(edit_line, line_delta, removed_nl, &mut d);
        if !ok {
            return (false, false);
        }
        let shift = |x: usize| -> usize { (x as i64 + line_delta).max(0) as usize };
        // 三处「行号 > edit_line 平移」（数学区域 / 警报折叠区 / 标题折叠体）同规则——
        // 因各自容器形态不同（MathRegion.range / (Range,_) / Range）保留显式循环，
        // 平分逻辑一致：`start > edit_line` 才平移两端（跨编辑线已由上方
        // `region_containing` 排除）。
        for reg in &mut d.math_regions {
            if reg.range.start > edit_line {
                reg.range.start = shift(reg.range.start);
                reg.range.end = shift(reg.range.end);
            }
        }
        for (r, _) in &mut d.alert_fold_regions {
            if r.start > edit_line {
                *r = shift(r.start)..shift(r.end);
            }
        }
        if line_delta != 0 {
            // 只平移**编辑线之下**的键（区域整体下方 → 其所有行都 > edit_line，见上方
            // `region_containing(edit_line)` 已排除跨线区域）——编辑线上方的区域行号
            // 不动，误平移会让 paint 的 `alert_region_kinds` 查新行号 miss（callout 左条
            // 掉色）。旧实现无条件平移全部键（合并走整建掩盖了此 bug；Cut-1a 让合并可
            // 平移后暴露，一并修正）。
            let old = std::mem::take(&mut d.alert_region_kinds);
            d.alert_region_kinds =
                rustc_hash::FxHashMap::with_capacity_and_hasher(old.len(), Default::default());
            for (l, k) in old {
                if l > edit_line {
                    d.alert_region_kinds.insert(shift(l), k);
                } else {
                    d.alert_region_kinds.insert(l, k);
                }
            }
        }
        for hb in &mut d.heading_fold_bodies {
            if hb.start > edit_line {
                *hb = shift(hb.start)..shift(hb.end);
            }
        }
        (true, changed)
    }

    /// M5-B3-1 增补（**块内结构编辑局部重扫回填**，替代整篇重建）：`edit_line` 落在
    /// 既有区域（math `$$…$$` / 可折叠 callout / 标题折叠体）**内部**、且编辑窗口未
    /// 新建/破坏任何区域**边界**时——该区域几何可证不变（仅内部内容/行数变化）→ 就地
    /// 回填该区域（math 重拼 `source`；三表区间随 `line_delta` 平移），不递增
    /// `regions_ver`（`derived` Rc 就地修补，`fp_sets` 由 `regions_shift_ver++` 重建）。
    ///
    /// 每张表**独立**判定（可嵌套：`$$` 块可落在折叠标题体/`>` 引述之下；`alert_regions`
    /// 不受代码围栏约束，`$$` 块与 callout 不能同线但可嵌套于不同表）。逐表不变量：
    /// - **math**：编辑线严格在开、闭围栏之间（非围栏行，`region_containing(incl_start)`
    ///   会把 `==start` 的围栏行也算内部 → 显式 `edit_line <= start` 排除）；闭围栏不在
    ///   被删除行窗（`end-1 <= edit_line+removed_nl` 即被吞）→ 闭围栏下移 `line_delta`、
    ///   `source` 由新 doc 行 `[start+1, end_new-1)` 重拼（`$$` 块内部无其它 `$$` 围栏，
    ///   故只需防「窗口新起 `$$`」→ `trim()=="$$"` 即回退）。
    /// - **alert**：编辑线严格在 marker 行之后（`> [!]`）；末行 `>` 体未被吸收；窗口每行
    ///   仍是普通 `>` 引述体（`blockquote_prefix` 有 + 非新 marker）——否则区域缩水/分裂。
    ///   折叠态来自 marker 行（未动）→ 保留。
    /// - **heading-fold**：编辑线严格在标题行之后；section 终止行（下一同/高级标题，
    ///   `heading_fold_regions` 的 stop）未被吸收；窗口无新标题行（否则 section 提前终止 /
    ///   新建嵌套折叠）→ 区间平移。
    ///
    /// 任一张表不能证明不变量 → 返回 `(false, _)`，调用方回退整篇重建（与旧语义逐位
    /// 一致：旧实现「落在区域内」一律整建，本函数只把**可证明**的子集放行局部）。被删
    /// 除行窗内区域**起始行**被吞的情形由 `shift_derived_after_edit` 前置 `abs_starts`
    /// 判定兜底。返回 `(ok, changed)`：`changed=true` 表示就地改动了某区域内容/几何
    /// ——`fold_plan` 的 deltas 增量平移前提被破坏，须回退整建（见
    /// `WyRenderModel::struct_region_content_changed`）。
    fn try_local_rescan_inside_regions(
        &self,
        edit_line: usize,
        line_delta: i64,
        removed_nl: usize,
        d: &mut WyDerived,
    ) -> (bool, bool) {
        let mut changed = false;
        let inserted_nl = (line_delta + removed_nl as i64).max(0) as usize;
        let max_line = self.doc.line_starts().len().saturating_sub(1);
        // 编辑影响的**新**行窗（含插入行）：局部重扫只需证明这些行不引入区域边界。
        let win_hi = (edit_line + inserted_nl).min(max_line);
        // ① 数学块 `$$…$$` 内部。
        let math_inside =
            super::view::region_containing(&d.math_regions, |r| r.range.clone(), edit_line, true);
        if let Some(midx) = math_inside {
            let rng = d.math_regions[midx].range.clone();
            // 开围栏行被编辑（==start）或闭围栏行（end-1）落在被删除行窗/被编辑行 →
            // 边界可能被拆 → 无法局部。
            if edit_line <= rng.start || rng.end.saturating_sub(1) <= edit_line + removed_nl {
                return (false, changed);
            }
            // 窗口内新起 `$$` 围栏行 → 块分裂/提前闭合 → 整建。
            for l in edit_line..=win_hi {
                if self.doc.line_str(l).trim() == "$$" {
                    return (false, changed);
                }
            }
            let new_end = (rng.end as i64 + line_delta).max(rng.start as i64 + 2) as usize;
            let source = if rng.start + 1 < new_end.saturating_sub(1) {
                (rng.start + 1..new_end.saturating_sub(1))
                    .map(|l| self.doc.line_str(l))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            changed = true;
            d.math_regions[midx].range = rng.start..new_end;
            d.math_regions[midx].source = source;
        }
        // ② 警报（可折叠 callout）内部。
        let alert_inside = d
            .alert_fold_regions
            .iter()
            .position(|(r, _)| r.start <= edit_line && edit_line < r.end);
        if let Some(aidx) = alert_inside {
            let (rng, folded) = d.alert_fold_regions[aidx].clone();
            if edit_line <= rng.start || rng.end.saturating_sub(1) <= edit_line + removed_nl {
                return (false, changed);
            }
            // 窗口每行仍须是普通 `>` 引述体（存 `>` 前缀且非新 marker）：
            // 前缀丢失 → 区域缩水；新 marker → 分裂。任一不合格即整建。
            for l in edit_line..=win_hi {
                let raw = self.doc.line_str(l);
                let is_body = inline_style::blockquote_prefix(&raw)
                    .map(|p| recognition::alert_prefix(&raw[p..]).is_none())
                    .unwrap_or(false);
                if !is_body {
                    return (false, changed);
                }
            }
            let new_end = (rng.end as i64 + line_delta).max(rng.start as i64 + 1) as usize;
            changed = true;
            d.alert_fold_regions[aidx] = (rng.start..new_end, folded);
        }
        // ③ 标题折叠体内部。
        let head_inside =
            super::view::region_containing(&d.heading_fold_bodies, |r| r.clone(), edit_line, true);
        if let Some(hidx) = head_inside {
            let rng = d.heading_fold_bodies[hidx].clone();
            if edit_line <= rng.start || rng.end <= edit_line + removed_nl {
                return (false, changed);
            }
            // 窗口内出现新标题行 → section 提前终止 / 新建（折叠）子项 → 整建。
            for l in edit_line..=win_hi {
                let raw = self.doc.line_str(l);
                if inline_style::line_heading_level(&raw).is_some() {
                    return (false, changed);
                }
            }
            let new_end = (rng.end as i64 + line_delta).max(rng.start as i64 + 1) as usize;
            changed = true;
            d.heading_fold_bodies[hidx] = rng.start..new_end;
        }
        (true, changed)
    }

    /// 从块元数据构造可编辑区域（代码内容行 / 表格表头+数据行）。`rebuild_block_regions`
    /// 与 `update_block_regions_after_edit`（窗口重算）共用同一构造。
    fn region_for_block_meta(m: &BlockMeta) -> Option<BlockRegion> {
        use crate::markdown::parse::RowKind;
        match m.kind {
            RowKind::Code => {
                let lo = m.src_line as usize + 1;
                // 空代码块（aux=0）没有内容行：hi = lo - 1 = src_line（lo > hi）。
                // `is_fence_line` 照旧：开围栏 lo-1、闭围栏 hi+1（= src_line+1）。
                let hi = lo.saturating_add(m.aux as usize).saturating_sub(1);
                Some(BlockRegion::Code { lo, hi })
            }
            RowKind::Table => {
                let header = m.src_line as usize;
                let dlo = header + 2;
                // aux = 数据行数；0 数据行时 dhi = header+1（仅表头 + 分隔行，dlo > dhi）。
                let dhi = header + 1 + m.aux as usize;
                Some(BlockRegion::Table { header, dlo, dhi })
            }
            _ => None,
        }
    }

    pub(crate) fn rebuild_block_regions(&mut self) {
        let n = self.doc.block_count();
        let mut regions: Vec<BlockRegion> = Vec::new();
        for i in 0..n {
            let Some(m) = self.doc.block_meta(i) else {
                continue;
            };
            if let Some(r) = Self::region_for_block_meta(&m) {
                regions.push(r);
            }
        }
        self.block_regions = regions;
    }

    /// B4：结构编辑后的 `block_regions` **增量更新**——替代每键 O(块数) 整表重建
    /// [`Self::rebuild_block_regions`]（6MB/10 万块 debug ~5.9ms/键）。
    ///
    /// 结构编辑是**局部**的：只有与「被删/被换行窗」`[edit_line, edit_line+removed_nl]`
    /// 相交的旧块可能变化（Enter 分裂、退格合并、围栏跨界、块被整段删除），以及
    /// 「插入行窗」`[edit_line, edit_line+inserted_nl]` 内新出现的块（粘贴多个代码/
    /// 表格块也全部在此窗内重算）。做法：旧区域按**所属块行跨度**（代码含上下围栏
    /// `lo-1..=hi+1`；表格 `header..=dhi`）分类——完全在编辑线上方（owner_hi <
    /// edit_line）原样保留；完全在旧窗口之后（owner_lo > old_end）整行号平移
    /// `line_delta`；与旧窗口相交（触及围栏/表边界或块内容，无法证明局部安全，如删除
    /// 开围栏暴露下游表格/代码块）→ 整表重建 [`Self::rebuild_block_regions`]。保留区域
    /// 还须与新 doc 块元数据一致（防下游解析变化）否则同样整表重建。通过校验后重算新
    /// doc 中从 `edit_line` 所在块到 `inserted_nl` 末尾所在块的全部区域，按所属块首行
    /// 有序插回（与已平移的同首行区域去重：插入尾部未变的下一块）。
    /// 块数剧变（|Δ|>2）或编辑块 kind/src/aux 变化（`geo_same=false`）也回退整表重建。
    fn update_block_regions_after_edit(
        &mut self,
        edit_line: usize,
        line_delta: i64,
        removed_nl: usize,
        inserted_nl: usize,
        prev_count: usize,
        geo_same: bool,
    ) {
        let n = self.doc.block_count();
        if n == 0 {
            self.block_regions.clear();
            return;
        }
        // 块数剧变（一次替换/粘贴产生/删除大量块）或编辑块 kind/src/aux 变化（块被吞并/
        // 分裂/变成表格/围栏等）→ 局部窗口假设无法确保覆盖全部变化，直接整表重建
        // （O(块数)，仅结构编辑的稀有路径）。
        if prev_count.abs_diff(n) > 2 || !geo_same {
            self.rebuild_block_regions();
            return;
        }
        // 区域所属块行跨度（含围栏/分隔行）统一走 `block_region_owner_span`（唯一真源）。
        let shift = |r: &BlockRegion, d: i64| -> BlockRegion {
            let sh = |x: usize| (x as i64 + d).max(0) as usize;
            match r {
                BlockRegion::Code { lo, hi } => BlockRegion::Code {
                    lo: sh(*lo),
                    hi: sh(*hi),
                },
                BlockRegion::Table { header, dlo, dhi } => BlockRegion::Table {
                    header: sh(*header),
                    dlo: sh(*dlo),
                    dhi: sh(*dhi),
                },
            }
        };
        let old_end = edit_line.saturating_add(removed_nl);
        // 1) 旧区域分类 + 安全校验（不持新 doc 借用做 mut 重建）：
        //    - 与旧窗口相交的旧区域触及围栏/表边界或块内容 → 无法证明局部安全
        //      （删除开围栏暴露下游表格/代码块等）→ 整表重建。
        //    - 编辑线上方区域原样保留、旧窗口之后整行号平移。
        //    - 保留区域必须仍与新文档块元数据一致（防新围栏吞并下游旧块、表格向后延伸等）。
        let mut kept: Vec<BlockRegion> = Vec::with_capacity(self.block_regions.len());
        let needs_rebuild = {
            let doc = &self.doc;
            let mut bad = false;
            for &r in &self.block_regions {
                let (mn, mx) = block_region_owner_span(&r);
                if mn <= old_end && mx >= edit_line {
                    bad = true;
                    break;
                }
                if mx < edit_line {
                    kept.push(r);
                } else if mn > old_end {
                    kept.push(shift(&r, line_delta));
                } else {
                    bad = true;
                    break;
                }
            }
            if !bad {
                for r in &kept {
                    let line = match r {
                        BlockRegion::Code { lo, .. } => lo.saturating_sub(1),
                        BlockRegion::Table { header, .. } => *header,
                    };
                    let bi = doc.block_index_for_line(line);
                    let matches = doc
                        .block_meta(bi)
                        .and_then(|m| Self::region_for_block_meta(&m))
                        .as_ref()
                        == Some(r);
                    if !matches {
                        bad = true;
                        break;
                    }
                }
            }
            bad
        };
        if needs_rebuild {
            self.rebuild_block_regions();
            return;
        }
        // 2) 新 doc 重算受影响块：编辑线所在块 ..= 插入行窗末行所在块（覆盖粘贴多个块时
        //    窗内全部代码/表格块）。块序升序，按所属块首行插回排序序列。
        let doc = &self.doc;
        let last_line = doc.line_starts().len().saturating_sub(1);
        let start_blk = doc.block_index_for_line(edit_line.min(last_line)).min(n - 1);
        let end_line = edit_line.saturating_add(inserted_nl).min(last_line);
        let end_blk = doc.block_index_for_line(end_line).min(n - 1);
        for i in start_blk..=end_blk {
            let Some(m) = doc.block_meta(i) else { continue };
            let Some(r) = Self::region_for_block_meta(&m) else {
                continue;
            };
            if kept.contains(&r) {
                continue;
            }
                let rk = block_region_owner_span(&r).0;
                let pos = kept.partition_point(|k| block_region_owner_span(k).0 < rk);
            kept.insert(pos, r);
        }
        self.block_regions = kept;
    }

    /// `line` 所在的可编辑块区域（代码内容行 / 表格表头+数据行）。
    /// `block_regions` 按所属块行跨度起点升序且互不重叠 → 二分候选（O(log n)）替代线性扫。
    fn region_content(&self, line: usize) -> Option<BlockRegion> {
        let regions = &self.block_regions;
        let idx = regions.partition_point(|r| block_region_owner_span(r).0 <= line);
        let r = *regions.get(idx.checked_sub(1)?)?;
        match r {
            BlockRegion::Code { lo, hi } if line >= lo && line <= hi => Some(r),
            BlockRegion::Table { header, dlo, dhi }
                if line == header || (line >= dlo && line <= dhi) =>
            {
                Some(r)
            }
            _ => None,
        }
    }

    /// `line` 是否为可编辑块区域的**围栏行**（代码 ``` 标记行 / 表格分隔行；只读）。
    /// 围栏行恒落在所属区域块跨度内；相邻块可首尾相接 → 二分后检查末两个候选。
    fn is_fence_line(&self, line: usize) -> bool {
        let regions = &self.block_regions;
        let idx = regions.partition_point(|r| block_region_owner_span(r).0 <= line);
        let start = idx.saturating_sub(2);
        for r in &regions[start..idx] {
            let (mn, mx) = block_region_owner_span(r);
            if line < mn || line > mx {
                continue;
            }
            let hit = match r {
                BlockRegion::Code { lo, hi } => {
                    line + 1 == *lo || (line > 0 && line - 1 == *hi)
                }
                BlockRegion::Table { dlo, .. } => line + 1 == *dlo,
            };
            if hit {
                return true;
            }
        }
        false
    }

    /// `line` 是否落在可编辑块区域的**内容行**内（可编辑）。
    fn in_block_content(&self, line: usize) -> bool {
        self.region_content(line).is_some()
    }

    /// （仅测试）围栏行判定（空代码块开/闭围栏仍只读）。
    #[cfg(test)]
    pub(crate) fn is_fence_line_for_test(&self, line: usize) -> bool {
        self.is_fence_line(line)
    }

    /// （仅测试）行是否落在块内容区内（空代码块闭围栏不得当内容行）。
    #[cfg(test)]
    pub(crate) fn in_block_content_for_test(&self, line: usize) -> bool {
        self.in_block_content(line)
    }

    /// （仅测试）`region_content` 二分探针：返回
    /// `(二分命中, 线性参考命中, 二分比较次数, 区域总数)`；并 `debug_assert` 与生产
    /// `in_block_content` 同结果，供 batch3b 断言 O(log n) 而非 O(n)。
    #[cfg(test)]
    pub(crate) fn region_query_probe_for_test(&self, line: usize) -> (bool, bool, usize, usize) {
        let regions = &self.block_regions;
        let mut probes = 0usize;
        let idx = regions.partition_point(|r| {
            probes += 1;
            block_region_owner_span(r).0 <= line
        });
        let binary_hit = match idx.checked_sub(1).and_then(|i| regions.get(i).copied()) {
            Some(BlockRegion::Code { lo, hi }) => line >= lo && line <= hi,
            Some(BlockRegion::Table { header, dlo, dhi }) => {
                line == header || (line >= dlo && line <= dhi)
            }
            None => false,
        };
        let linear_hit = regions.iter().any(|r| match r {
            BlockRegion::Code { lo, hi } => line >= *lo && line <= *hi,
            BlockRegion::Table { header, dlo, dhi } => {
                line == *header || (line >= *dlo && line <= *dhi)
            }
        });
        debug_assert_eq!(
            binary_hit,
            self.in_block_content(line),
            "二分探针必须与生产 region_content 同结果 (line={line})"
        );
        (binary_hit, linear_hit, probes, regions.len())
    }

    /// 表格内容行：取离 `col` 最近的单元格内容边界 `(start, end)`（相对行首）。
    /// 非表格行/无格 → None。引号内表格先剥 `>` 前缀再拆格，格区间回加前缀
    /// （对齐 `Doc::table_row_maps` 的换算，见 doc.rs）。
    fn table_cell_bounds(&self, line: usize, col: usize) -> Option<(usize, usize)> {
        if !matches!(self.region_content(line), Some(BlockRegion::Table { .. })) {
            return None;
        }
        let raw = self.line_text(line);
        let prefix =
            crate::markdown::parse::inline_style::blockquote_prefix(&raw).unwrap_or(0);
        let stripped = &raw[prefix.min(raw.len())..];
        let cells: Vec<(Range<usize>, gpui::SharedString, Vec<usize>)> =
            crate::markdown::parse::split_table_cells_mapped(stripped)
                .into_iter()
                .map(|(r, text, map)| {
                    (
                        r.start + prefix..r.end + prefix,
                        text,
                        map.into_iter().map(|b| b + prefix).collect(),
                    )
                })
                .collect();
        if cells.is_empty() {
            return None;
        }
        let idx = (0..cells.len())
            .min_by_key(|&i| {
                let r = &cells[i].0;
                if col < r.start {
                    r.start - col
                } else {
                    col.saturating_sub(r.end)
                }
            })
            .unwrap_or(0);
        let r = &cells[idx].0;
        Some((r.start, r.end))
    }

    /// 表格内容行内的 caret 钳到最近单元格内容区间 `[start, end]`（不落在管道/空白上）。
    fn clamp_caret_table(&self, line: usize, col: usize) -> Option<usize> {
        let (s, e) = self.table_cell_bounds(line, col)?;
        Some(self.line_start(line) + col.clamp(s, e.max(s)))
    }

    /// 从 `line` 向下找第一个**非围栏**行（可含当前行；跳过连续围栏行）。
    fn prev_render_line(&self, line: usize) -> usize {
        let mut l = line;
        while l > 0 && self.is_fence_line(l) {
            l -= 1;
        }
        l
    }

    /// 从 `line` 向上找第一个**非围栏**行（可含当前行；跳过连续围栏行）。
    fn next_render_line(&self, line: usize) -> usize {
        let total = self.doc.line_starts().len();
        let mut l = line;
        while l + 1 < total && self.is_fence_line(l) {
            l += 1;
        }
        l
    }
    /* ---------- 编辑操作（源字节域） ---------- */

    /// 开启「编辑日志」收集（方案2：切回源码编辑区按序重放）。仅 App 对 live2 实例调；
    /// 其余实例（`md_wy` 右栏预览等）一律不开启，避免把旁路/预览增删误收进日志。
    pub fn capture_live_ops(&mut self) {
        self.live_ops.get_or_insert_with(Vec::new);
    }

    /// 取走并清空「编辑日志」（App `commit_live` 消费；此后实体随即销毁）。返回空 =
    /// 本次 live 会话无任何内容变更（等价旧的 `live2_dirty == false` 判定；二者都只由
    /// 内容变更置位，`WyEvent::Changed` 与 op 缴存同源）。
    pub fn take_live_ops(&mut self) -> Vec<(Range<usize>, SharedString)> {
        self.live_ops.take().unwrap_or_default()
    }

    /// 核心编辑：替换 `[start, end)` → `text`，重建模型、移光标、通知。
    /// 任意替换都会收敛选区（无选区）与 IME 组合区间（替换后由输入处理器重设）。
    /// **所有编辑**（输入/剪贴板/退格/任务框翻转/警报折叠）都从这里过——每笔真实
    /// 内容变更先记入撤销栈（D1）；**B2 事务合并**：连续同意图且邻接的编辑并入同一
    /// 撤销单元（连续打字/相邻退格/同点删除），只在「新事务起点」push 快照。
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        // 只读门控（A1）：`set_editable(false)` 后一律短路——输入/IME/粘贴/退格/删除/
        // Enter/撤销/重做等一切内容变更都汇聚到本函数，这里硬门控即杜绝只读预览改动。
        if !self.editable {
            return;
        }
        let len = self.len();
        let r = range.start.min(len)..range.end.min(len);
        if r.start == r.end && text.is_empty() {
            return;
        }
        let _t_rr = crate::prof::begin();
        // 编辑前被替换区间（cross_newline / 标记计数 / 撤销意图用；O(被删长)）。
        let removed = self.doc.slice_str(r.clone());
        let inserted_len = text.len();
        // —— 编辑日志（方案2）：每笔真实内容变更缴存 `(字节区间, 新文本)` op，供切回
        // 源码编辑区按序重放（撤销/重做的净逆操作同样经 `apply_raw_edit` 缴存，按序重放
        // 即得最终态，见 `apply_raw_edit` 尾部同款缴存）。仅 live2 收集（`md_wy` 不开）。
        if let Some(log) = &mut self.live_ops {
            log.push((r.clone(), SharedString::from(text)));
        }
        // —— B2 撤销单元 + 事务合并（无定时器确定性判定，同 editor/undo.rs）——
        self.record_undo_unit(&r, &removed, text);
        // 原地 rope 编辑（`Doc::edit`：COW remove+insert + 增量块扫描 + 增量行起始）——
        // 不再每键拼一份 6MB 整串再分配/复制（旧 `next` String + Arc 包装是 6MB 文档
        // ~5-6ms/键的根因）；`content` 字段随之取消，rope 为唯一真源。
        let edit_line = self.row_col(r.start).0;
        // 编辑前该行内容（region 签名对比用；非结构性编辑行边界不变）与插入列。
        let old_line = self.doc.line_str(edit_line);
        let start_col = r.start.saturating_sub(self.line_start(edit_line));
        let prev_count = self.doc.block_count();
        // 编辑前被编辑块的几何（kind/src_line/aux）——用于判定是否需要降级为结构编辑：
        // 代码/表格**内容行**的非换行键入块数/几何都变 → 走非结构路径（Patch + 局部
        // 作废整形缓存），免整篇 Pass1 高度重建 + fold_plan 重建 + block_regions 整表
        // 扫描（旧实现 `in_code_table` 一律 structural → 表内每键 ~140ms）。
        let edit_blk = self.doc.block_index_for_line(edit_line);
        let prev_geo = self
            .doc
            .block_meta(edit_blk)
            .map(|m| (m.kind, m.src_line, m.aux));
        // 编辑前被编辑块的内容指纹（整形缓存**内容寻址**键）：编辑后内容已变 → 剔除
        // 旧指纹行（否则旧条目滞留到被 LRU 淘汰；测试与内存卫生都要它即时消失）。
        let old_cid = frame::block_content_id(&self.doc, edit_blk);
        self.doc.edit(r.clone(), text);
        let cross_newline = text.contains('\n') || removed.contains('\n') || text.contains('\r');
        let breaks_fence = text.contains("```") || text.trim_start().starts_with('|');
        let count_same = self.doc.block_count() == prev_count;
        // 几何不变 = 新块 meta 与编辑前 (kind, src_line, aux) 逐项一致；不一致（块被
        // 吞并/分裂/变成表格/围栏等）必须结构重建。
        let geo_same = match (self.doc.block_meta(edit_blk), prev_geo) {
            (Some(nm), Some(om)) => nm.kind == om.0 && nm.src_line == om.1 && nm.aux == om.2,
            _ => false,
        };
        let structural = cross_newline || breaks_fence || !count_same || !geo_same;
        // Pass1 增量重估定位 + 整形/预热缓存作废（结构 vs 非结构两路，见 `invalidate_after_edit`）。
        self.invalidate_after_edit(
            edit_line, edit_blk, prev_count, structural, old_cid, &removed, text,
        );
        // —— 内容派生（derived）的增量判定（详见 `update_derived_after_edit`）——
        self.update_derived_after_edit(
            edit_line,
            &old_line,
            start_col,
            structural,
            geo_same,
            text,
            &removed,
            prev_count,
        );

        self.caret = (r.start + inserted_len).min(self.len());
        self.sel_anchor = None;
        // IME 组合与普通编辑共用本入口：非 IME 编辑（粘贴/退格/删除/折叠写回等）落地即清
        // marked，防 Windows IME 下一次以 range=None 把陈旧区间当组合再次替换（重插入/错位/
        // 重复串）。IME 自身组合更新（mark=true）由 `ime::replace` 在 apply_edit 之后重建
        // marked、组合提交（mark=false）随后亦清 marked——此处清空不改变最终组合态，与
        // `apply_raw_edit` 的同款清空姿势对齐（P1-C3）。
        self.marked = None;
        // 输入/删除/粘贴 → 静止期常亮（blink 暂停，先亮住再继续闪）。
        self.caret_phase.kick();
        *self.rd.borrow_mut().frame.borrow_mut() = None;
        self.rd.borrow().invalidate_content();
        crate::prof::end("wy.replace_range", _t_rr);
        cx.emit(WyEvent::Changed);
        cx.notify();
    }

    /// B2 撤销单元 + 事务合并（无定时器确定性判定，同 `editor/undo.rs`）：
    /// 「同意图且邻接」→ 并入当前打开的单元（净 `insert`/`delete` 累积成一次替换），
    /// 否则关闭上一个单元并入栈并开新单元；200 深可覆盖远多于 200 字符的内容。
    /// 返回是否并入上一事务。
    fn record_undo_unit(&mut self, r: &Range<usize>, removed: &str, text: &str) -> bool {
        let inserted_len = text.len();
        let intent = if removed.is_empty() && !text.is_empty() && !text.contains('\n') {
            EditKind::Typing
        } else if !removed.is_empty() && text.is_empty() {
            // 纯删除：退格（r.end == 光标）vs 正向删除（r.start == 光标）。
            if self.caret == r.end {
                EditKind::Backspace
            } else {
                EditKind::Delete
            }
        } else {
            EditKind::Atomic
        };
        // 邻接几何（wysiwyg 私有语义；Typing 用**当前插入长**、editor 用**上一插入长**，
        // 差异及 cooperative/换行门差异见 `editor_core::undo::should_merge_undo` 注解，
        // Batch E / P13 不强行统一）：「同意图 + 位置」。
        let adjacent = match self.last_edit {
            Some((k, s, _e)) if k == intent => match intent {
                // 纯插入区间零宽：上一编辑的**插入终点** = 其起点 + 插入（当前）长。
                EditKind::Typing => r.start == s + inserted_len,
                EditKind::Backspace => r.end == s, // 向后退格首尾相接
                EditKind::Delete => r.start == s,  // 同起点延伸
                EditKind::Atomic => false,
            },
            _ => false,
        };
        // I1 时间窗 + Atomic 门 + cooperative 门收敛到 `editor_core::undo::should_merge_undo`
        // （Batch E / P13，与 editor/undo.rs 共用；std 单调钟纯时间判定，无定时器副作用）。wysiwyg 无
        // cooperative 标志：光标移动已置空 `last_edit`/`last_edit_at` 等效断层
        // （editor/undo.rs 的 `set_cooperative(false)`）→ cooperative 恒传 true。
        let merges = editor_core::undo::should_merge_undo(
            match intent {
                EditKind::Typing => editor_core::EditIntent::Typing,
                EditKind::Backspace => editor_core::EditIntent::Backspace,
                EditKind::Delete => editor_core::EditIntent::Delete,
                EditKind::Atomic => editor_core::EditIntent::Atomic,
            },
            adjacent,
            self.last_edit_at
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(0),
            true,
        );
        if merges {
            // 并入打开单元：净区间/文本按意图累积（逆操作坐标不变形，见 UndoUnit）。
            let u = self.open_unit.as_mut().expect("能合并必已有打开的单元");
            u.insert.push_str(text);
            match intent {
                EditKind::Backspace => {
                    // 新增删除在左侧：`removed` 前插、区间起点左移（退格序列自右向左）。
                    u.delete = format!("{removed}{}", u.delete);
                    u.range.start = u.range.start.saturating_sub(removed.len());
                }
                // 同点删除延伸：删除文本按序追加。
                EditKind::Delete => u.delete.push_str(removed),
                _ => {} // 纯键入：insert 已追加，delete 保持（纯键入时为空）。
            }
            u.range.end = u.range.start + u.insert.len();
        } else {
            // 关闭上一个打开的单元（撤销单元自此固化）并入栈，开新单元。
            if let Some(prev) = self.open_unit.take() {
                self.push_undo_unit(prev);
            }
            self.open_unit = Some(UndoUnit {
                range: r.start..(r.start + inserted_len),
                insert: text.to_string(),
                delete: removed.to_string(),
                caret_before: self.caret,
                forward_caret: 0, // undo 时再写
            });
        }
        self.redo_stack.clear();
        self.last_edit = Some((intent, r.start, r.start + inserted_len));
        self.last_edit_at = Some(std::time::Instant::now());
        merges
    }

    /// 入撤销栈（深度上限 [`UNDO_LIMIT`]，超出丢最旧）。
    fn push_undo_unit(&mut self, u: UndoUnit) {
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(u);
    }

    /// IME 组合撤销统一入口（`ImeTextHost::apply_edit` 唯一转发点，见 input.rs）：
    /// 按 `ime::replace` 给的意图分发——
    /// - `Atomic` = 组合更新/确认（mark=true）：首条更新先锚定「截断深度 + 组合起
    ///   点净编辑锚点」，随后照常进 `replace_range` 逐条记录 = 安全兜底（组合被打断
    ///   未走提交/取消时逐单元可撤销不失效）；
    /// - `Atomic + 空文本` = 组合取消（`ime::replace` 空替换分支）：删除组合占位、
    ///   截断回组合起点、不留孤儿撤销单元；
    /// - `Typing` + 组合进行中 = 组合提交（mark=false）：接管为「整段组合 = 单一
    ///   撤销单元」。
    /// 普通英文打字的撤销合并行为不变（不经本入口的 `replace_range` 原样）。
    pub(crate) fn ime_host_apply_edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        intent: base::EditIntent,
        cx: &mut Context<Self>,
    ) {
        match intent {
            base::EditIntent::Atomic if text.is_empty() => {
                // 组合取消。仅当组合真正在途（marked 仍占位）才走「截断 + 无孤儿
                // 单元」；组合被普通编辑打断后（marked 已清）到的空替换 = 普通原子
                // 删除（原语义）。
                if self.ime_compose_undo_depth.is_some() && self.marked.is_some() {
                    self.finish_ime_compose(range, text, cx);
                } else {
                    self.replace_range(range, text, cx);
                }
            }
            base::EditIntent::Atomic => {
                // 组合更新替换的是 marked 区间；marked 已空 = 首条组合，或被普通编辑
                // 打断后重开 → 重锚定组合起点与截断深度（防拿陈旧锚点做整段合并）。
                if self.ime_compose_undo_depth.is_none() || self.marked.is_none() {
                    self.begin_ime_compose(range.clone());
                }
                self.replace_range(range, text, cx);
            }
            base::EditIntent::Typing
                if self.ime_compose_undo_depth.is_some() && self.marked.is_some() =>
            {
                self.finish_ime_compose(range, text, cx);
            }
            _ => self.replace_range(range, text, cx),
        }
    }

    /// 组合首条更新：先把组合前滞留的未提交单元固化（保证截断深度 = 栈长包含组合前
    /// 全部已输入内容，且首条组合更新——常见为 Typing 意图——不会并入组合前的开放
    /// 单元），再记录「已提交栈长」为截断深度 + 组合起点净编辑锚点。
    fn begin_ime_compose(&mut self, range: Range<usize>) {
        if let Some(prev) = self.open_unit.take() {
            self.push_undo_unit(prev);
        }
        // 清 last_edit 合并链：组合前最后一次打字与首条组合更新坐标相邻易误判「同意图
        // 邻接」、但 open_unit 已关 → 合并分支会对 None 的 open_unit panic（撤销/重做
        // 收敛的同一姿势）。
        self.last_edit = None;
        self.last_edit_at = None;
        self.ime_compose_undo_depth = Some(self.undo_stack.len());
        let old_text = self.doc.slice_str(range.clone());
        self.ime_compose_anchor = Some((range.start, old_text, self.caret));
    }

    /// 组合提交/取消共用：应用最终替换（提交：组合内容 → 最终文本；取消：→ 空）→
    /// 截断回组合起点（丢弃组合期间逐条单元 + 末条滞留开放单元，保留组合前历史）→
    /// 以「组合前被替换文本 → 最终文本」重建单条**净撤销单元**（无净变更不落单元）。
    /// 无组合状态却收到提交/取消（异常时序）→ 走普通编辑主链。
    fn finish_ime_compose(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let Some(depth) = self.ime_compose_undo_depth else {
            self.replace_range(range, text, cx);
            return;
        };
        let anchor = self.ime_compose_anchor.take();
        let r_start = range.start;
        // 应用最终替换（照常进 record_undo_unit，产生的栈内单元/开放单元随后一并截断）。
        self.replace_range(range, text, cx);
        self.undo_stack.truncate(depth.min(self.undo_stack.len()));
        // 组合末条更新/提交通常仍滞留 open_unit——连同丢弃，防止组合期间的悬空内容被
        // 后续编辑二次并入（孤儿单元），由下方净单元单点承接。
        self.open_unit = None;
        let (start, pre_text, caret_before) =
            anchor.unwrap_or((r_start, String::new(), self.caret));
        if text != pre_text {
            self.push_undo_unit(UndoUnit {
                range: start..start + text.len(),
                insert: text.to_string(),
                delete: pre_text,
                caret_before,
                forward_caret: 0,
            });
        }
        // 清 last_edit 合并链（同 `begin_ime_compose`）：组合结束 = 干净断点。取消的空
        // 替换在 `record_undo_unit` 记下 Backspace 意图、而本次开放单元已连同截断丢弃
        // ——若不清零，300ms 内「同意图邻接」的后续编辑（取消后立即退格）会命中
        // `should_merge_undo=true`、对 None 的 `open_unit` expect 崩溃；
        // 提交路径末次替换记 Atomic（永不合并）本不可达，这里统一复位收口两路径。
        self.last_edit = None;
        self.last_edit_at = None;
        self.clear_ime_compose();
    }

    /// 复位组合撤销追踪（组合结束：提交/取消/unmark）。仅复位追踪字段——组合期间
    /// 逐条记录的单元由调用方决定：`finish_ime_compose` 截断重建，纯 unmark（无编辑
    /// 缓冲回滚）保留为逐单元可撤销 = 安全兜底（见 input.rs `set_marked_bytes`）。
    pub(crate) fn clear_ime_compose(&mut self) {
        self.ime_compose_undo_depth = None;
        self.ime_compose_anchor = None;
    }

    /// Pass1 增量重估定位 + 整形/预热缓存作废：编辑行的**前一内容行**之后的块全部未变
    /// （前缀高度复用，不整篇重估）；结构编辑保留 < edit_blk 前缀的整形/重试缓存并归零
    /// 预热，非结构编辑只作废受影响块（块下标稳定）。
    #[allow(clippy::too_many_arguments)] // 编辑管线的正交输入
    fn invalidate_after_edit(
        &mut self,
        edit_line: usize,
        edit_blk: usize,
        prev_count: usize,
        structural: bool,
        old_cid: u64,
        removed: &str,
        text: &str,
    ) {
        // 每轮编辑先清「结构编辑待消费」标志；结构性分支再置位（见字段注释）。
        self.rd.borrow_mut().struct_edit_pending.set(false);
        // 内容寻址整形缓存：被编辑块旧指纹行先剔除（内容已变，本帧起按新指纹重排）。
        self.rd
            .borrow_mut()
            .shape_rows
            .borrow_mut()
            .invalidate_ids(&[old_cid]);
        // Pass1 增量高度重估起点；三段式（前缀 / 变化中段 / 尾部复用）定位用。
        self.rd.borrow_mut().struct_dirty_line.set(edit_line);
        self.rd
            .borrow_mut()
            .struct_old_end_line
            .set(edit_line + removed.matches('\n').count());
        self.rd
            .borrow_mut()
            .struct_line_delta
            .set(text.matches('\n').count() as i64 - removed.matches('\n').count() as i64);
        if structural {
            self.rd.borrow().invalidate_struct();
            *self.rd.borrow_mut().pending_patch_blocks.borrow_mut() = None;
            // 结构编辑：块行号/身份可能位移 → 数学位图钉随行号作废。
            self.clear_math_pins();
            // 结构编辑：以 src_line 为键的视图态按编辑几何平移（上方保留、旧窗口丢弃、
            // 下方随 line_delta 平移）——由 `update_derived_after_edit` 统一做（需
            // start_col / old_line_len）。
            // fold_plan deltas 增量平移的编辑信息：被编辑块旧下标 + 块数净增。
            self.rd.borrow_mut().struct_blk_old.set(edit_blk);
            self.rd
                .borrow_mut()
                .struct_blk_span_delta
                .set(self.doc.block_count() as i64 - prev_count as i64);
            self.rd.borrow_mut().struct_edit_pending.set(true);
            // 整形缓存**内容寻址**（`frame::block_content_id`）：位移但内容未变的块指纹
            // 不变 → Pass2 自动命中，无需 retain_prefix；只有内容真正变化的块（编辑块，
            // 指纹已变）自然 miss。（旧实现按块下标键，这里曾不得不 retain_prefix 保前缀
            // 丢后缀，Enter 仍整带重排。）notdef 重试表仍按下标：前缀保留、≥ edit 作废。
            let prefix_keep = edit_blk.min(prev_count);
            self.rd
                .borrow_mut()
                .notdef_retry
                .borrow_mut()
                .retain_prefix(prefix_keep);
            // 结构编辑清空整形缓存 → 预热进度全部作废：归零方向/偏差/带序号，
            // 下一帧由带序号跨界重新判定方向（否则拿旧 dir 在空区间空转）。
            // 静置门控签名一并复位（内容已变，下一 prewarm 帧按「变化帧」放行）。
            let rd = self.rd.borrow_mut();
            let mut pw = rd.prewarm.borrow_mut();
            pw.dir = 0;
            pw.bias = 0;
            pw.last_band_idx = None;
            pw.idle = 0;
            pw.sig = None;
        } else {
            // 非结构性：块下标稳定，记受影响的编辑行块。
            let blk = self.doc.block_index_for_line(edit_line);
            *self.rd.borrow_mut().pending_patch_blocks.borrow_mut() = Some(vec![blk]);
            // 该块内容变了 → 指纹自然变 → 整形缓存自生效（无需显式作废）。
            self.rd
                .borrow_mut()
                .notdef_retry
                .borrow_mut()
                .clear_block(blk);
        }
    }

    /// 内容派生（derived）的增量判定（详见 `region_line_sig`）：更新 math/alert 标记计数；
    /// 结构编辑把派生区域**行号平移**（B3 增量）并重建 block_regions；非结构编辑比对行
    /// 签名，签名不变即区域结构不变 → 走数学块 source 小修补（都不全篇重建）。
    /// 目标：**纯文本键入**（非结构、行签名不变、不在数学块内）不动 `regions_ver`
    /// → `derived` Rc 跨键复用——大文档（尤其结构密集）「输入卡死」的根因是旧实现
    /// 每键对全篇 `math_regions`×2 + `alert_*`×2 + 行内逐行扫 ≈1s。
    /// （公式光栅已走「可见带懒加载」，不再需要另一路全篇数学重扫信号。）
    /// M5-B3-1 子项 3：**签名变化但可精确证明区域结构未变**的行（普通行↔普通行，行内
    /// `$` 有无翻转）不再整篇重建（见 [`Self::maybe_patch_sig_changed_plain`]）。
    /// 子项 4：结构编辑纯插入且未新建命中折叠键标题 → 行号平移（含标题折叠体），
    /// **跨行删除/合并** 回退整篇重建。
    #[allow(clippy::too_many_arguments)]
    fn update_derived_after_edit(
        &mut self,
        edit_line: usize,
        old_line: &str,
        start_col: usize,
        structural: bool,
        geo_same: bool,
        text: &str,
        removed: &str,
        prev_count: usize,
    ) {
        {
            let rd = self.rd.borrow_mut();
            rd.math_dollar_cnt.set(
                rd.math_dollar_cnt.get() + text.bytes().filter(|&b| b == b'$').count()
                    - removed.bytes().filter(|&b| b == b'$').count(),
            );
        }
        {
            let rd = self.rd.borrow_mut();
            rd.alert_marker_cnt.set(
                rd.alert_marker_cnt.get() + text.matches("[!").count()
                    - removed.matches("[!").count(),
            );
        }
        if structural {
            // 行索引 / 块结构变化：派生区域**行号平移**——编辑线之上的区域不变、之下
            // 平移 Δ；有区域跨线 / 派生未缓存才回退整篇重建。可编辑块区域（代码/表格）
            // 下标随之变化 → 一并重建（否则导航判定错位）。
            let line_delta =
                (text.matches('\n').count() as i64) - (removed.matches('\n').count() as i64);
            let removed_nl = removed.matches('\n').count();
            let inserted_nl = text.matches('\n').count();
            // 以 src_line 为键的视图态（代码/表格/数学横向滚动、mermaid 缩放、数学自然宽）：
            // 旧窗口丢弃 + 窗外随 line_delta 平移（上方保留），不把旧块状态误套同线新块。
            self.shift_view_state_after_edit(edit_line, old_line.len(), start_col, removed, text);
            let (shift_ok, content_changed) =
                self.shift_derived_after_edit(edit_line, line_delta, removed_nl);
            if !shift_ok {
                self.rd.borrow().invalidate_regions();
            } else if self.edit_window_creates_folded_heading(edit_line, text.matches('\n').count())
                || self.edit_window_creates_region_marker(edit_line, text.matches('\n').count())
            {
                // M5-B3-1 子项 4：**插入窗口新建了命中已折叠键的标题行**（重复折叠
                // 同款标题：行号平移只能搬旧折叠体、无法新建折叠体）→ 回退整篇重建。
                // Cut-1a 补口：**新建区域起始行**（`$$` 围栏 / 整行 `$$…$$` / `> [!]`
                // 警报）同理——平移搬不动「还没建出来」的区域（见
                // `edit_window_creates_region_marker`）。
                // （Cut-1a：跨行删除/合并的边界语义已由 `shift_derived_after_edit` 的
                // 显式区域边界判定承担——纯文本合并不再无谓整建。）
                self.rd.borrow().invalidate_regions();
            } else {
                // 成功平移 / 局部重扫回填：region 结构不变、只是行号动 → 递增 `fp_sets`
                // 缓存键的行号平移分量（集合命中旧行号即错）。局部重扫改动了区域
                // 内容/几何（`content_changed`）时，`fold_plan` deltas 的增量平移前提被
                // 破坏（未闭合 `$$` 的卡块远离编辑行会留陈旧卡高）→ 置 `fold_plan`
                // 整建标志（读取即清；整建 O(块数)，远便宜于 `derived` 的 O(N) 全文重扫）。
                if content_changed {
                    self.rd.borrow_mut().struct_region_content_changed.set(true);
                }
                {
                    let rd = self.rd.borrow_mut();
                    rd.regions_shift_ver
                        .set(rd.regions_shift_ver.get().wrapping_add(1));
                }
            }
            // B4：`block_regions` 增量更新（编辑线附近重算 + 其余平移），不再每键
            // O(块数) 整表扫描（6MB/10 万块 debug ~5.9ms/键）；块数剧变回退整表重建。
            self.update_block_regions_after_edit(
                edit_line,
                line_delta,
                removed_nl,
                inserted_nl,
                prev_count,
                geo_same,
            );
        } else {
            // 非结构性：代码/表格区域布局不变 → `block_regions` 复用，跳过
            // `rebuild_block_regions` 的 O(块数) 整表扫描（6MB/6 万块 debug ~2.3ms/键，
            // 是「输入"仍卡"」里仅次于整串复制的第二大头；`structural` 判定已保证
            // 非结构性编辑既不跨行、也不在代码/表格块内 → 区域必然不变）。
            let new_line = self.doc.line_str(edit_line);
            if region_line_sig(old_line) != region_line_sig(&new_line) {
                // 该行 region 签名变了（出现/消失 `$`、``` 、`[!` 或 `$$` 边界等）。
                // M5-B3-1 子项 3：普通行 ↔ 普通行（行内 `$` 有无翻转）可精确判定区域
                // 结构未变 → 只补受影响块 source；其余签名变化仍整篇重建。
                if self.maybe_patch_sig_changed_plain(edit_line, old_line, &new_line) {
                    // 本地已修补，`regions_ver` 不递增（derived Rc 跨键复用）。
                } else {
                    self.rd.borrow().invalidate_regions();
                }
            } else {
                let _t_m = crate::prof::begin();
                // 快路径：区域结构不变，只做受影响点的小修补（都不全篇重建）——
                // 编辑行在 `$$…$$` 数学块内 → 重算该块 `source`（卡片 / 排版键正确，
                // 否则离开块后卡片显示旧公式）。
                self.patch_math_block_source(edit_line, &new_line);
                crate::prof::end("wy.rr.math", _t_m);
            }
        }
    }

    /// 结构编辑后的源行键视图态映射：
    /// - 纯插入（`removed` 空）且 `start_col == 0`：旧 `edit_line` 及之后全部平移；
    /// - 纯插入行尾（`start_col >= old_line_len`）：旧 `edit_line` 保留，其后平移；
    /// - 纯插入行中：旧 `edit_line` 丢弃，其后平移；
    /// - 删除/替换：旧 `edit_line` 丢弃；严格在 `edit_line..edit_line+removed_nl`
    ///   内旧行丢弃；若 `removed` 以换行结尾，则旧 `edit_line+removed_nl`（区间末端
    ///   下一行）未被触碰 → 随 `line_delta` 平移；否则该末行被改/合并 → 丢弃；
    ///   更后的行一律平移 `line_delta`。
    fn shift_view_state_after_edit(
        &mut self,
        edit_line: usize,
        old_line_len: usize,
        start_col: usize,
        removed: &str,
        text: &str,
    ) {
        let removed_nl = removed.matches('\n').count();
        let inserted_nl = text.matches('\n').count();
        let line_delta = inserted_nl as i64 - removed_nl as i64;
        let shift = move |l: usize| -> usize { (l as i64 + line_delta).max(0) as usize };
        let pure_insert = removed.is_empty();
        let ends_with_nl = removed.ends_with('\n');
        let old_end_line = edit_line.saturating_add(removed_nl);
        self.remap_src_line_view_state_by(&|l: usize| -> Option<usize> {
            if l < edit_line {
                return Some(l);
            }
            if pure_insert {
                if inserted_nl == 0 {
                    // 同一行内插入：行首/行尾保留该行键；行中内容已改 → 丢弃该行。
                    if l == edit_line && start_col > 0 && start_col < old_line_len {
                        return None;
                    }
                    return Some(l);
                }
                if start_col == 0 {
                    return Some(shift(l));
                }
                if l == edit_line {
                    return if start_col >= old_line_len {
                        Some(l)
                    } else {
                        None
                    };
                }
                return Some(shift(l));
            }
            // 删除/替换：旧编辑行必被改。
            if l == edit_line {
                return None;
            }
            if removed_nl > 0 {
                if l < old_end_line {
                    return None;
                }
                if l == old_end_line && !ends_with_nl {
                    return None;
                }
            }
            Some(shift(l))
        });
    }

    /// M5-B3-1 子项 3：非结构编辑、行签名变化，但可**精确判定**区域结构未变——
    /// 仅当编辑行「普通行 ↔ 普通行」（`is_plain_region_line`，class 7，任意行内 `$`
    /// 有无翻转）：`math_regions` 只认 `$$` 围栏行与整行 `$$…$$`，行内 `$` 由可见带
    /// 懒光栅 claim、不构成区域；`alert_*` 只认 `>`/`[!]` 前缀。该类编辑唯一可能影响
    /// 的区域是「恰为该 `$$…$$` 块 body 行」时的 source 内容 → 就地补块即可。
    /// 其余签名变化（围栏/`$$` 边界/警报/对齐标记出入）→ `false` 回退整篇重建。
    ///
    /// 权衡：本分支是「只加速常见路径、稀有路径保全量」——`$` 在普通文本行打出行内
    /// 公式是最常见触发面；`$$` 围栏出入/警报/代码围栏边界仍整篇重建（正确 > 速度；
    /// 增量开块本可前向扫到闭合围栏但风险高于收益，暂不）。
    fn maybe_patch_sig_changed_plain(
        &mut self,
        edit_line: usize,
        old_line: &str,
        new_line: &str,
    ) -> bool {
        // 只对「普通行 ↔ 普通行」做增量：任一侧是围栏/`$$` 边界/警报/对齐标记 →
        // 区域结构可能真的变 → 全篇重建。
        if !(is_plain_region_line(old_line) && is_plain_region_line(new_line)) {
            return false;
        }
        let derived = self.derived();
        let d = derived.borrow();
        let Some(idx) =
            super::view::region_containing(&d.math_regions, |r| r.range.clone(), edit_line, true)
        else {
            // 不在任何数学块内：行内 `$` 翻转不构成/不改变任何区域。
            return true;
        };
        let rng = d.math_regions[idx].range.clone();
        drop(d);
        // 单行 `$$x^2$$` / 开界或闭界围栏行本身 → 该块结构受直接影响 → 不能增量。
        if rng.end == rng.start + 1 || edit_line == rng.start || edit_line == rng.end - 1 {
            return false;
        }
        // 普通 body 行内的 `$` 翻转：块区间不变，只重拼该块 source。
        self.patch_math_block_source_at(edit_line, idx, new_line);
        true
    }

    /// 编辑行在 `$$…$$` 数学块内 → 就地重算该块 `source`（卡片 / 排版键正确，否则离开
    /// 块后卡片显示旧公式）。非结构编辑的两个走快路径的分支（签名不变、签名变但仅普通
    /// 行美元翻转）共用；都**不**整篇重建 derived。
    fn patch_math_block_source(&mut self, edit_line: usize, new_line: &str) {
        let derived = self.derived();
        let d = derived.borrow();
        if let Some(idx) =
            super::view::region_containing(&d.math_regions, |r| r.range.clone(), edit_line, true)
        {
            let rng = d.math_regions[idx].range.clone();
            drop(d);
            self.patch_math_block_source_impl(edit_line, idx, new_line, &rng);
        }
    }
    /// 已知块下标版的 source 修补（`maybe_patch_sig_changed_plain` 已定位 idx，省一次二分）。
    fn patch_math_block_source_at(&mut self, edit_line: usize, idx: usize, new_line: &str) {
        let derived = self.derived();
        let d = derived.borrow();
        let rng = d.math_regions[idx].range.clone();
        drop(d);
        self.patch_math_block_source_impl(edit_line, idx, new_line, &rng);
    }
    fn patch_math_block_source_impl(
        &self,
        _edit_line: usize,
        idx: usize,
        new_line: &str,
        rng: &std::ops::Range<usize>,
    ) {
        let derived = self.derived();
        let mut d2 = derived.borrow_mut();
        let old_src = d2.math_regions[idx].source.clone();
        let new_source = if rng.end == rng.start + 1 {
            // 单行 `$$x^2$$`：source = 行内内层。
            inline_style::one_line_math(new_line)
                .map(str::to_string)
                .unwrap_or(old_src)
        } else if rng.start + 1 < rng.end.saturating_sub(1) {
            let hi = rng.end.saturating_sub(1);
            (rng.start + 1..hi)
                .map(|l| self.doc.line_str(l))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        if d2.math_regions[idx].source != new_source {
            d2.math_regions[idx].source = new_source;
            // 数学块 source 变了 → 推进最小有效版本（只进 fold_plan 缓存键），使卡片
            // 高度/整篇总高下一帧即按新公式重算（否则沿用旧缓存高度）。
            self.rd.borrow().invalidate_math_source();
        }
    }

    /// M5-B3-1 子项 4 守卫：结构编辑**插入窗口**（`edit_line..=edit_line + 插入换行数`）
    /// 内出现了「`heading_fold_regions` 会认作标题且命中已折叠键」的新行——行号平移只能
    /// 搬旧折叠体、无法新建折叠体（同键标题多处重复折叠）→ 返回 `true` 让调用方回退
    /// 整篇重建。只在有折叠态时干活（O(插入行数) 次 line_str + HashSet 查，单键 Enter ≈
    /// 常数）；行号平移本身已在 `shift_derived_after_edit` 处理「编辑线落在体**内**」。
    fn edit_window_creates_folded_heading(&self, edit_line: usize, inserted_nl: usize) -> bool {
        let rd = self.rd.borrow();
        let folded = rd.folded_headings.borrow();
        if folded.is_empty() {
            return false;
        }
        let max_line = self.doc.line_starts().len().saturating_sub(1);
        for l in edit_line..=(edit_line + inserted_nl).min(max_line) {
            let raw = self.doc.line_str(l);
            if inline_style::line_heading_level(&raw).is_some() && folded.contains(raw.trim()) {
                return true;
            }
        }
        false
    }

    /// 记录撤销快照并做一次文本替换（任务框 toggle / 警报折叠共用）。
    /// 快照与重做栈的维护在 [`Self::replace_range`] 内统一完成。
    /// Cut-1a 补口：结构编辑**插入窗口**（`edit_line..=edit_line + 插入换行数`）内出现了
    /// **新建的区域起始行**（`math_regions`/`alert_regions` 会认作开界的 `$$` 围栏 / 整行
    /// `$$…$$` / `> [!]` 警报）——行号平移只能搬旧区域、无法**新建**区域，纯平移会在
    /// 派生里留下陈旧空表（例：纯文本文档粘贴/合并出一个 `$$` 围栏行，`shift_derived_after_edit`
    /// 对空缓存返回 true，`derived()` 命中旧 `regions_ver` 的空 Rc → 数学块隐形）。
    /// 返回 `true` 让调用方回退整篇重建。先计数短路（无 `$`/`[!` 必无此类区域），
    /// O(插入行数) 次 `line_str`——纯文本合并窗口内无任何区域开界 → 不影响 Cut-1a 快路径。
    fn edit_window_creates_region_marker(&self, edit_line: usize, inserted_nl: usize) -> bool {
        if self.rd.borrow().math_dollar_cnt.get() == 0
            && self.rd.borrow().alert_marker_cnt.get() == 0
        {
            return false;
        }
        let max_line = self.doc.line_starts().len().saturating_sub(1);
        for l in edit_line..=(edit_line + inserted_nl).min(max_line) {
            let raw = self.doc.line_str(l);
            if raw.trim() == "$$" || inline_style::one_line_math(&raw).is_some() {
                return true;
            }
            if let Some(p) = inline_style::blockquote_prefix(&raw)
                && inline_style::alert_prefix(&raw[p..]).is_some()
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn apply_edit(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.replace_range(range, text, cx);
    }

    /// 翻转第 `line` 行（`> [!NOTE]-` / `+`）的折叠符（C3）：`-`→`+` 展开、`+`→`-` 折叠。
    pub(crate) fn toggle_alert_fold_at_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let start = self.line_start(line);
        let end = self.line_end(line).max(start);
        let raw = self.doc.slice_str(start..end);
        if let Some((at, cur)) = recognition::alert_fold_char(&raw) {
            let range = start + at..start + at + 1;
            let repl = if cur { "+" } else { "-" };
            if range.end <= end {
                self.apply_edit(range, repl, cx);
            }
        }
    }

    /// 翻转第 `line` 行标题的折叠态（视图本地，不写源码）：`## Goals` body 行折叠。
    /// 折叠时若光标在该 section 的 body 内会被 reveal 弹开（折叠无效），先把光标
    /// 放到标题行末尾（与 live 的 `move_to(end)` 同款）。
    pub(crate) fn toggle_heading_fold_at_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let start = self.line_start(line);
        let end = self.line_end(line).max(start);
        let key = self.doc.slice_str(start..end).trim().to_string();
        if key.is_empty() {
            return;
        }
        let was_folded = self.rd.borrow().folded_headings.borrow().contains(&key);
        if !was_folded {
            // 折叠前：光标若在 section body 内，先移到标题行末（否则 body 有光标被 reveal）。
            let single = std::collections::HashSet::from([key.clone()]);
            let crow = self.row_col(self.caret()).0;
            if inline_style::heading_fold_regions(&self.doc.text_shared(), &single)
                .iter()
                .any(|r| crow > r.start && crow < r.end)
            {
                self.set_caret(end);
            }
        }
        {
            let rd = self.rd.borrow_mut();
            let mut folded = rd.folded_headings.borrow_mut();
            if was_folded {
                folded.remove(&key);
            } else {
                folded.insert(key);
            }
        }
        // 折叠态变化 → `fold_plan` 缓存失效（滚动/带移动间不重算，但折叠变必须重建）。
        self.rd.borrow().invalidate_fold();
        // M5-B3-1 子项 4：标题折叠体列表是 `fold_plan` sets 输入之一、按 `fold_ver`
        // 进缓存键——这里**就地**重扫进 `derived`（`regions_ver` 键不变 → 不整篇重建；
        // 折叠翻转本身稀有，允许一次 O(n) 全扫 + `text_shared`；逐键输入/Enter 不再触达）。
        if let Some((_, rc)) = &*self.rd.borrow().derived.borrow() {
            let mut d = rc.borrow_mut();
            let rd = self.rd.borrow();
            let folded = rd.folded_headings.borrow();
            d.heading_fold_bodies = if folded.is_empty() {
                Vec::new()
            } else {
                inline_style::heading_fold_regions(&self.doc.text_shared(), &folded)
            };
        }
        *self.rd.borrow_mut().frame.borrow_mut() = None;
        cx.notify();
    }

    /// 翻转第 `line` 行任务框（C1）：`[ ]`↔`[x]`。
    pub(crate) fn toggle_checkbox_at_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let start = self.line_start(line);
        let end = self.line_end(line).max(start);
        let raw = self.doc.slice_str(start..end);
        if let Some(new_line) = inline_style::toggle_task_checkbox(&raw) {
            self.apply_edit(start..end, &new_line, cx);
        }
    }
    /// 撤销（D1）：把当前打开的撤销单元固化入栈，弹出上一单元并沿增量管道打回其
    /// **净逆操作**（不再整体重建模型）；被撤销的单元（带撤销瞬间光标）进重做栈。
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        crate::prof::op_start("undo");
        if let Some(u) = self.open_unit.take() {
            self.push_undo_unit(u);
        }
        if let Some(mut u) = self.undo_stack.pop() {
            // 重做恢复位定格为「按下撤销瞬间」的光标（同 `editor/undo.rs`）。
            u.forward_caret = self.caret;
            self.redo_stack.push(u.clone());
            let target = u.caret_before;
            self.apply_raw_edit(u.range.clone(), &u.delete, target, cx);
        }
        self.last_edit = None;
        self.last_edit_at = None;
    }

    /// 重做（D1）。
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        crate::prof::op_start("redo");
        if let Some(u) = self.open_unit.take() {
            self.push_undo_unit(u);
        }
        if let Some(u) = self.redo_stack.pop() {
            self.undo_stack.push(u.clone());
            let target = u.forward_caret;
            // 前向：当前文档在 `[range.start, range.start+delete.len())` 处是 `delete`，
            // 用 `insert` 换回（撤销的逆）。
            let r = u.range.start..(u.range.start + u.delete.len());
            self.apply_raw_edit(r, &u.insert, target, cx);
        }
        self.last_edit = None;
        self.last_edit_at = None;
    }

    /// A3：只读右栏预览的**增量桥**——把左栏源码编辑区同一次增删（`CodeEditor::take_last_edit`
    /// 的 `(start, old_end, head)` 轨迹）重放过来。复用 undo/redo 的增量管线
    /// `apply_raw_edit`（`Doc::edit` 增量块扫描 + Pass1 三段式 + derived 小修补 + 单块整形
    /// 作废），**不写撤销栈**（预览不参与撤销）、光标保持原位（只读光标不可见勿动）、
    /// **绕过 `editable` 门控**（桥是宿主同步写，非用户编辑；用户的一切编辑入口仍被 A1
    /// 短路）。同步保持：装配源与编辑区同源，此后逐键重放 → 预览恒等于编辑区文本。
    pub fn preview_apply_edit(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let len = self.len();
        let r = range.start.min(len)..range.end.min(len);
        if r.start == r.end && text.is_empty() {
            return;
        }
        let cur = self.caret;
        self.apply_raw_edit(r, text, cur, cx);
    }

    /// 撤销/重做共用增量编辑：与 `replace_range` 完全同款（`Doc::edit` 增量块扫描 +
    /// Pass1 三段式重估 + derived 小修补 + 单块整形作废 + 结构判定），**唯二区别**：
    /// 不写撤销单元（本调用由 undo/redo 发起）、光标按目标位放置。UndoUnit 的
    /// `range`/`insert`/`delete` 组合即自带精确坐标，直接复用这套增量管线——
    /// 大文档撤销从「整体重建 6.4MB」降到「一次局部增量编辑」。
    fn apply_raw_edit(
        &mut self,
        range: Range<usize>,
        text: &str,
        target_caret: usize,
        cx: &mut Context<Self>,
    ) {
        let len = self.len();
        let r = range.start.min(len)..range.end.min(len);
        if r.start == r.end && text.is_empty() {
            return;
        }
        let _t_rr = crate::prof::begin();
        // —— 编辑日志（方案2）：撤销/重做（与 `preview_apply_edit` 的右栏桥）共用本
        // 增量管道。撤销/重做也经此缴存 op → live 会话编辑日志按序重放即得最终文本。
        // 右栏 `md_wy` 未开启收集，其逐 op 桥重放（`preview_apply_edit`）不会误入日志。
        if let Some(log) = &mut self.live_ops {
            log.push((r.clone(), SharedString::from(text)));
        }
        let removed = self.doc.slice_str(r.clone());
        let edit_line = self.row_col(r.start).0;
        let old_line = self.doc.line_str(edit_line);
        let start_col = r.start.saturating_sub(self.line_start(edit_line));
        let prev_count = self.doc.block_count();
        let edit_blk = self.doc.block_index_for_line(edit_line);
        let prev_geo = self
            .doc
            .block_meta(edit_blk)
            .map(|m| (m.kind, m.src_line, m.aux));
        // 与 `replace_range` 同：剔除被编辑块的旧内容指纹行（内容寻址缓存）。
        let old_cid = frame::block_content_id(&self.doc, edit_blk);
        self.doc.edit(r.clone(), text);
        let cross_newline = text.contains('\n') || removed.contains('\n') || text.contains('\r');
        let breaks_fence = text.contains("```") || text.trim_start().starts_with('|');
        let count_same = self.doc.block_count() == prev_count;
        let geo_same = match (self.doc.block_meta(edit_blk), prev_geo) {
            (Some(nm), Some(om)) => nm.kind == om.0 && nm.src_line == om.1 && nm.aux == om.2,
            _ => false,
        };
        let structural = cross_newline || breaks_fence || !count_same || !geo_same;
        self.invalidate_after_edit(
            edit_line, edit_blk, prev_count, structural, old_cid, &removed, text,
        );
        self.update_derived_after_edit(
            edit_line,
            &old_line,
            start_col,
            structural,
            geo_same,
            text,
            &removed,
            prev_count,
        );
        self.caret = target_caret.min(self.len());
        self.sel_anchor = None;
        self.marked = None;
        // 撤销/重做等净逆操作落地 → 静止期常亮。
        self.caret_phase.kick();
        *self.rd.borrow_mut().frame.borrow_mut() = None;
        self.rd.borrow().invalidate_content();
        crate::prof::end("wy.replace_range", _t_rr);
        cx.emit(WyEvent::Changed);
        cx.notify();
    }

    pub(crate) fn backspace(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        // 选中的图片对象：Backspace 删除整张图片行（含换行；记撤销栈）。
        if let Some(line) = self.selected_image.get() {
            self.delete_selected_image(line, cx);
            return;
        }
        // 选中的**行内**图片：Backspace 删除整段 `![…](…)`（保留行内其它文本；记撤销栈）。
        if let Some(refd) = self.selected_inline_image.get() {
            self.delete_selected_inline_image(refd, cx);
            return;
        }
        crate::prof::op_start("backspace");
        // 有选区 → 直接删选区（等价退格删除选中文字）。
        if let Some(range) = self.selection() {
            return self.replace_range(range, "", cx);
        }
        let at = self.caret.min(self.len());
        if at == 0 {
            return;
        }
        // 围栏/单元格边界守卫：退格不得删到代码块首内容行行首（会吃掉 ``` 围栏的
        // `\n`）或表格单元格内容起点（会吃掉 `| `）。
        let (bl, bcol) = self.row_col(at);
        if self.backspace_blocked(bl, bcol) {
            return;
        }
        // 上一字符起点（rope char boundary 回溯，O(chars)，不复制前缀整串）。
        let prev0 = self.doc.rope().floor_char_boundary(at - 1);
        // CRLF：`\r\n` 当一个换行单元——退格删跨行换行不得只删一半（删 `\n` 留孤立
        // `\r` 污染源文本，或光标落 `\r` 后删 `\r` 留 `\n`）。只在被删字符确实属于
        // 换行单元时归并（删单行内文本不受影响，LF 文档逐字节不变）。
        let (prev, del_end) = {
            let rope = self.doc.rope();
            if prev0 > 0 && rope.byte(prev0) == b'\n' && rope.byte(prev0 - 1) == b'\r' {
                (prev0 - 1, at) // 删的是 `\r\n` 的 `\n` → 前导 `\r` 一并纳入
            } else if rope.byte(prev0) == b'\r' && at < self.len() && rope.byte(at) == b'\n' {
                (prev0, at + 1) // 删的是 `\r\n` 的 `\r`（光标落两者之间）→ 跟随的 `\n` 一并纳入
            } else {
                (prev0, at)
            }
        };
        self.replace_range(prev..del_end, "", cx);
    }

    /// 退格是否被边界守卫拦截（代码首内容行行首 / 表格单元格内容起点 / 图片 alt 起点）。
    fn backspace_blocked(&self, line: usize, col: usize) -> bool {
        match self.region_content(line) {
            Some(BlockRegion::Code { lo, .. }) => line == lo && col == 0,
            Some(BlockRegion::Table { .. }) => self
                .table_cell_bounds(line, col)
                .is_some_and(|(s, _)| col <= s),
            None => {
                // 图片行 alt：起点即 `![` 边界，退格不得吃到图片标记（行会变非图片）。
                self.image_alt_segment(line)
                    .is_some_and(|(lo, _)| col <= lo)
            }
        }
    }

    pub(crate) fn delete(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        // 选中的图片对象：Delete 删除整张图片行（含换行；记撤销栈）。
        if let Some(line) = self.selected_image.get() {
            self.delete_selected_image(line, cx);
            return;
        }
        // 选中的**行内**图片：Delete 删除整段 `![…](…)`（保留行内其它文本；记撤销栈）。
        if let Some(refd) = self.selected_inline_image.get() {
            self.delete_selected_inline_image(refd, cx);
            return;
        }
        crate::prof::op_start("delete");
        if let Some(range) = self.selection() {
            return self.replace_range(range, "", cx);
        }
        let at = self.caret.min(self.len());
        if at >= self.len() {
            return;
        }
        // 围栏/单元格边界守卫：删除不得删到代码块末内容行行尾（会把闭合围栏并进
        // 内容行）或表格单元格内容尾（会吃掉 `|`）。
        let (dl, dcol) = self.row_col(at);
        if self.delete_blocked(dl, dcol) {
            return;
        }
        // 下一字符尾（rope char boundary，O(chars)）。
        let end = self.doc.rope().ceil_char_boundary(at + 1);
        // CRLF：删 `\n`（行尾换行、`at` 落在 CRLF 的 `\n` 上）→ 前导 `\r` 一并纳入删除
        // 区间（`\r\n` 当一个换行单元），不留孤立 `\r` 污染源文本。单行内文本无此形态。
        let start =
            if at > 0 && self.doc.rope().byte(at) == b'\n' && self.doc.rope().byte(at - 1) == b'\r'
            {
                at - 1
            } else {
                at
            };
        self.replace_range(start..end, "", cx);
    }

    /// 删除是否被边界守卫拦截（代码末内容行行尾 / 表格单元格内容尾 / 图片 alt 尾）。
    fn delete_blocked(&self, line: usize, col: usize) -> bool {
        match self.region_content(line) {
            Some(BlockRegion::Code { hi, .. }) => {
                let len = self.line_end(line) - self.line_start(line);
                line == hi && col >= len
            }
            Some(BlockRegion::Table { .. }) => self
                .table_cell_bounds(line, col)
                .is_some_and(|(_, e)| col >= e),
            None => {
                // 图片行 alt：尾即 `](` 边界，删除不得吃到闭合中括号（行会变非图片）。
                self.image_alt_segment(line)
                    .is_some_and(|(_, hi)| col >= hi)
            }
        }
    }

    /// E3（+H2 修复）：Tab 键。无选区 → 光标处插入一小段**可见缩进**；**有选区** →
    /// 与编辑区 `indent_selected_lines` 同语义：对选区覆盖的源行逐行行首前缀缩进
    /// （零删除、一次原子、选区平移仍覆盖原行）。
    ///
    /// H2 根因：真机 Windows 生产字形用 `DirectWriteTextSystem`，直接把 `\t` 喂给它
    /// 排成零宽（layout 位置只按逐字形 advance 累加，Tab 的推进不计入）→ 「光标
    /// 动但没插入」；而 headless `#[gpui::test]` 用 `NoopTextSystem`（每字符统一 0.6em）
    /// 测不出。故插入单位 = 4 个空格（与编辑区 `tab_size=4` 同格，真机 DirectWrite
    /// 对空格排正常可见宽）。
    ///
    /// 经 `replace_range` 走同一撤销栈/事件/缓存作废主链；标题标记引导区
    /// （`swallow_title_guide_space`）内按 Tab 视同按空格整体吞掉（见下方守卫），与
    /// 空格键同语义。只读门控由调用方（render 只在 `editable` 时登记本动作）与这里的
    /// `!self.editable` 双层兜底。
    pub(crate) fn tab_insert(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        crate::prof::op_start("tab");
        let Some(sel) = self.selection() else {
            // H2/S2 一致：标题标记引导区（`# ` … 首个内容字符之前）内按 Tab 视同按
            // 空格——整体吞掉、不落盘。若无此闸，Tab 的 4 空格会绕过 S2（S2 只在
            // `replace_text_utf16` 的单空格路径判定）在 `# ` 后留下 `#     ` 脏前缀，
            // 正是 S2 要防的；渲染虽 trim、切源码视图/存盘即现（与空格键表现分裂）。
            if self.swallow_title_guide_space(self.caret) {
                return;
            }
            // 无选区：光标处插入可见缩进（空格；与编辑区 tab 同单位）。
            base::tab_diag::diag("wy-insert", || {
                format!("off={}", self.caret)
            });
            self.replace_range(self.caret..self.caret, TAB_INDENT, cx);
            return;
        };
        base::tab_diag::diag("wy-indent", || "lines".into());
        self.indent_selected_lines(sel, cx);
    }

    /// delta：选区 + Tab → 对「选区覆盖的源行」逐行行首前缀一层 4 空格缩进。整段作为
    /// **一笔原子替换**（单 undo 事务、单次缓冲编辑、零删除），而非逐选区整段替换成
    /// 单个 `\t`（旧行为 = 数据破坏，选中内容全部丢失）。选区两端按「其前已插缩进
    /// 数」平移，仍覆盖原几行。列表行前缀 4 空格缩进即嵌套一层 = 用户接受的语义
    /// （不特判）。
    ///
    /// 用 WY 源字节行结构（[`Self::row_col`]/[`Self::line_start`]/[`Self::line_end`]）
    /// 实现；被替换段 = 首选中行的行首 → 选区终点（末行含未选中前缀也会被行首缩进，
    /// 这是「选中即缩进该行」的标准语义）。
    fn indent_selected_lines(&mut self, sel: Range<usize>, cx: &mut Context<Self>) {
        let len = self.len();
        let sel = sel.start.min(len)..sel.end.min(len);
        if sel.end <= sel.start {
            return;
        }
        let line_a = self.row_col(sel.start).0;
        let line_b = self.row_col(sel.end - 1).0;
        let span_start = self.line_start(line_a);
        let span_end = sel.end.max(span_start);
        if span_end <= span_start {
            return;
        }
        // 各源行行首（编辑前坐标，升序）；用于选区端点平移计数。
        let line_starts: Vec<usize> =
            (line_a..=line_b).map(|r| self.line_start(r)).collect();
        // 行首逐个前缀缩进（尾换行后的幻影空行不插；CRLF 的 `\r` 视为行内容保留）。
        let old_span = self.doc.slice_str(span_start..span_end);
        let mut new_span =
            String::with_capacity(old_span.len() + TAB_INDENT.len() * line_starts.len());
        let mut at_start = true;
        for ch in old_span.chars() {
            if at_start {
                new_span.push_str(TAB_INDENT);
                at_start = false;
            }
            if ch == '\n' {
                at_start = true;
            }
            new_span.push(ch);
        }
        // 选区两端平移：`[span_start, e]` 内每处行首前缀了一次缩进（含 e 恰为行首）。
        let shift_endpoint = |e: usize| {
            e + TAB_INDENT.len() * line_starts.iter().filter(|&&s| s <= e).count()
        };
        let (anchor, head) = match self.sel_anchor {
            Some(a) => (a, self.caret),
            None => (self.caret, self.caret),
        };
        let new_anchor = shift_endpoint(anchor);
        let new_head = shift_endpoint(head);
        // 单笔原子替换（撤销栈 / 缓存作废 / 事件经 replace_range）。
        self.replace_range(span_start..span_end, &new_span, cx);
        // 还原选区覆盖范围（replace_range 会把光标收敛到插入终点并清选区）。
        self.sel_anchor = Some(new_anchor.min(self.len()));
        self.caret = new_head.min(self.len());
        self.caret_phase.kick();
    }

    pub(crate) fn newline(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        crate::prof::op_start("newline");
        // 表格内换行会拆坏表结构（MVP 先 no-op）；代码块内换行合法（分行）。
        // 图片行 alt（`![` 之后到 `](` 之前）内换行会拆坏图片语法 → 同样 no-op
        // （光标在 alt 内或未越过 alt 尾；越过整行尾（`)(src)` 之后）才放行）。
        let (nl, col) = self.row_col(self.caret);
        if matches!(self.region_content(nl), Some(BlockRegion::Table { .. }))
            || self
                .image_alt_segment(nl)
                .is_some_and(|(_lo, hi)| col <= hi)
        {
            return;
        }
        // 引号区内回车：自动续 `>` 前缀（保引用深度，`>> ` 续 `>> `）；
        // 引号内列表行再续列表 marker（`- ` / `1. ` 等），新行仍落在引用内
        // （2026-11-13）。表格已在上方 no-op，不会走到续写。
        let mut nl_text = String::from("\n");
        let raw = self.line_text(nl);
        if let Some(p) = crate::markdown::parse::inline_style::blockquote_prefix(&raw) {
            nl_text.push_str(&raw[..p]);
            let body = raw[p..].trim_start();
            // 引号内列表行续 marker（字面 `- `/`* `/`+ `/`1. `/`1) `）。
            let mut found = false;
            for m in ["- ", "* ", "+ "] {
                if body.strip_prefix(m).is_some() {
                    nl_text.push_str(m);
                    found = true;
                    break;
                }
            }
            if !found {
                let d = body.chars().take_while(|c| c.is_ascii_digit()).count();
                if (1..4).contains(&d) {
                    let after = &body[d..];
                    for m in [". ", ") "] {
                        if after.strip_prefix(m).is_some() {
                            nl_text.push_str(&body[..d + m.len()]);
                            break;
                        }
                    }
                }
            }
        }
        let range = self.selection().unwrap_or(self.caret..self.caret);
        self.replace_range(range, &nl_text, cx);
    }

    /* ---------- 光标移动 ---------- */

    pub(crate) fn move_left(&mut self) {
        self.move_left_select(false);
    }

    /// 光标左移。`select=true`（Shift+Left）固定 `sel_anchor` 建立并保持选区（与
    /// 编辑区 `arrow(true, -1, 0)` 同语义）；`false` 只移光标并收起选区。
    pub(crate) fn move_left_select(&mut self, select: bool) {
        // 编辑区同语义（`arrow(false, -1, 0)` 的 `!select && !is_collapsed` 分支）：
        // 无 Shift 且有选区 → 先收起选区到**选区起点**，不继续前移（VS Code 同款）。
        if !select && self.sel_anchor.is_some() && self.sel_anchor != Some(self.caret) {
            self.caret = self.sel_anchor.unwrap().min(self.caret);
            self.sel_anchor = None;
            self.moved();
            return;
        }
        if select && self.sel_anchor.is_none() {
            // Shift 首次按下：锚钉在当前 caret，此后固定、只移活动端（caret）。
            self.sel_anchor = Some(self.caret);
        }
        if !select {
            self.sel_anchor = None;
        }
        let (line, col) = self.row_col(self.caret);
        if let Some((lo, hi)) = self.editable_segment(line) {
            let seg_start = self.line_start(line) + lo;
            let seg_end = self.line_start(line) + hi;
            if col > lo {
                // 段内退一字符（rope char boundary，不复制前缀整串）。
                self.caret = self
                    .doc
                    .rope()
                    .floor_char_boundary(self.caret.saturating_sub(1))
                    .max(seg_start);
            } else if self.caret >= seg_start && self.caret < seg_end {
                // 段首（光标坐在标记后/代码内容行行首）→ 回上一**可视**行段尾
                // （跳过围栏行，光标绝不落进只读围栏）。
                self.caret = if line > 0 {
                    let p = self.prev_render_line(line - 1);
                    let e = self.line_end(p);
                    self.editable_segment(p)
                        .map_or(self.line_start(p), |(_l, h)| self.line_start(p) + h)
                        .min(e)
                        .max(self.line_start(p))
                } else {
                    0
                };
            }
        } else if line > 0 {
            let p = self.prev_render_line(line - 1);
            self.caret = self.line_end(p).max(self.line_start(p));
        } else if self.caret > 0 {
            self.caret -= 1;
        }
        self.moved();
    }

    pub(crate) fn move_right(&mut self) {
        self.move_right_select(false);
    }

    /// 光标右移。`select=true`（Shift+Right）固定 `sel_anchor` 建立并保持选区（与
    /// 编辑区 `arrow(true, 1, 0)` 同语义）；`false` 只移光标并收起选区。
    pub(crate) fn move_right_select(&mut self, select: bool) {
        // 编辑区同语义（`arrow(false, 1, 0)` 的 `!select && !is_collapsed` 分支）：
        // 无 Shift 且有选区 → 先收起选区到**选区终点**，不继续前移。
        if !select && self.sel_anchor.is_some() && self.sel_anchor != Some(self.caret) {
            self.caret = self.sel_anchor.unwrap().max(self.caret);
            self.sel_anchor = None;
            self.moved();
            return;
        }
        if select && self.sel_anchor.is_none() {
            self.sel_anchor = Some(self.caret);
        }
        if !select {
            self.sel_anchor = None;
        }
        let (line, _col) = self.row_col(self.caret);
        if let Some((lo, hi)) = self.editable_segment(line) {
            let seg_start = self.line_start(line) + lo;
            let seg_end = self.line_start(line) + hi;
            if self.caret < seg_end {
                // 先钳到段内（光标可能位于段前标记字节，如标题 `# ` 之后），再从该处
                // 前进一个 UTF-8 字符：`ceil_char_boundary(base+1)` 保证落在字符边界
                // （旧实现 `max(seg_start+1)` 会在段前光标/多字节首字符处落进字符中部）。
                let base = self.caret.max(seg_start);
                let n = self.doc.rope().ceil_char_boundary(base + 1);
                self.caret = n.min(seg_end).max(seg_start);
            } else {
                // 段尾 → 下一**可视**行段首（跳过围栏行）。
                self.caret = self.next_segment_start(line);
            }
        } else {
            self.caret = self.next_segment_start(line);
        }
        self.moved();
    }

    fn next_segment_start(&self, line: usize) -> usize {
        let total = self.doc.line_starts().len();
        if line + 1 < total {
            // 下一行是围栏（代码块边界）→ 跳到围栏之后的内容/段落行段首。
            let n = if self.is_fence_line(line + 1) {
                self.next_render_line(line + 1)
            } else {
                line + 1
            };
            self.editable_segment(n)
                .map_or(self.line_end(n), |(lo, _)| self.line_start(n) + lo)
        } else {
            self.len()
        }
    }

    pub(crate) fn move_up(&mut self) {
        self.move_up_select(false);
    }

    /// 光标上移。`select=true`（Shift+Up）固定 `sel_anchor` 建立并保持选区；
    /// `false` 只移光标并收起选区。纵向与编辑区同语义：起点 = 活动端（caret）。
    pub(crate) fn move_up_select(&mut self, select: bool) {
        if select && self.sel_anchor.is_none() {
            self.sel_anchor = Some(self.caret);
        }
        if !select {
            self.sel_anchor = None;
        }
        let (line, _) = self.row_col(self.caret);
        self.caret = if line > 0 {
            self.place_in_line(self.up_target(line), self.visual_col())
        } else {
            0
        };
        self.moved();
    }

    /// 光标向上移动的落点行（块内逐内容行；跨围栏/块边进出）。
    fn up_target(&self, line: usize) -> usize {
        match self.region_content(line) {
            // 代码/表格内容行内部：上一内容行；已是块首内容行 → 跳出到上一可视行。
            Some(BlockRegion::Code { lo, .. }) if line > lo => line - 1,
            Some(BlockRegion::Table { dlo, .. }) if line > dlo => line - 1,
            Some(_) | None => self.prev_render_line(line - 1),
        }
    }

    pub(crate) fn move_down(&mut self) {
        self.move_down_select(false);
    }

    /// 光标下移。`select=true`（Shift+Down）固定 `sel_anchor` 建立并保持选区；
    /// `false` 只移光标并收起选区。
    pub(crate) fn move_down_select(&mut self, select: bool) {
        if select && self.sel_anchor.is_none() {
            self.sel_anchor = Some(self.caret);
        }
        if !select {
            self.sel_anchor = None;
        }
        let (line, _) = self.row_col(self.caret);
        let total = self.doc.line_starts().len();
        self.caret = if line + 1 < total {
            self.place_in_line(self.down_target(line), self.visual_col())
        } else {
            self.len()
        };
        self.moved();
    }

    /// 光标向下移动的落点行（块内逐内容行；跨围栏/块边进出）。
    fn down_target(&self, line: usize) -> usize {
        match self.region_content(line) {
            // 代码/表格内容行内部：下一内容行；已是块末内容行 → 跳出到下一可视行。
            Some(BlockRegion::Code { hi, .. }) if line < hi => line + 1,
            // 表头 → 跳过分隔行，进入首数据行。
            Some(BlockRegion::Table { header, .. }) if line == header => {
                self.next_render_line(line + 1)
            }
            Some(BlockRegion::Table { dhi, .. }) if line < dhi => line + 1,
            Some(_) | None => {
                let nxt = line + 1;
                if self.is_fence_line(nxt) {
                    self.next_render_line(nxt)
                } else {
                    nxt
                }
            }
        }
    }

    /// 光标行内“可视列”（段内**字符**列，非字节）——上下移动保持列。`col` 由
    /// `row_col` 给出的是行内字节偏移，多字节字符（CJK）若按字节当列，上/下移动会
    /// 跳列甚至落到字符中部；这里按段内前缀 `chars().count()` 折算真实字符列。
    fn visual_col(&self) -> usize {
        let (line, _) = self.row_col(self.caret);
        if let Some((lo, hi)) = self.editable_segment(line) {
            let ls = self.line_start(line);
            let seg_start = ls + lo;
            let seg_end = ls + hi;
            let caret = self.caret.max(seg_start).min(seg_end);
            let byte_col = caret.saturating_sub(seg_start);
            self.doc
                .slice_str(seg_start..seg_start + byte_col)
                .chars()
                .count()
        } else {
            0
        }
    }

    /// 目标行按“可视列”（字符列）落位（限段）：取第 `col` 个字符的字节边界；超过
    /// 目标段字符数则落段尾（含末列，旧实现按字节截断且 `−1` 丢末列）。返回必为
    /// UTF-8 字符边界。
    fn place_in_line(&self, line: usize, col: usize) -> usize {
        let ls = self.line_start(line);
        let le = self.line_end(line);
        if let Some((lo, hi)) = self.editable_segment(line) {
            let seg_start = ls + lo;
            let seg_end = ls + hi;
            let text = self.doc.slice_str(seg_start..seg_end);
            if col == 0 {
                return seg_start.min(le);
            }
            for (i, (off, _)) in text.char_indices().enumerate() {
                if i == col {
                    return (seg_start + off).min(seg_end).min(le);
                }
            }
            seg_end.min(le)
        } else {
            le.max(ls)
        }
    }

    fn moved(&mut self) {
        // 方向键移动 → 打断撤销合并组。
        self.last_edit = None;
        self.last_edit_at = None;
        // 键盘光标移动 → 图片对象选中态作废（块图 + 行内图）：选中态只由鼠标点选/换源
        // 建立并保持，光标一旦被键盘移走，后续 Backspace/Delete 不得再命中残留的
        // `selected_image` 误删整张图片行。鼠标 `select_image` 内部置位后**不**走
        // `moved()`，本清除不回踩其置位时序（与鼠标 on_mouse_down / 换源清选同口径）。
        self.selected_image.set(None);
        self.selected_inline_image.set(None);
        // 方向键移动 → 静止期常亮（blink 暂停，先亮住再继续闪）。
        self.caret_phase.kick();
        // 表格内容行内：光标钳到最近单元格内容区间（不落在管道/空白上，避免输入破坏表）。
        let (line, col) = self.row_col(self.caret);
        if let Some(c) = self.clamp_caret_table(line, col) {
            self.caret = c;
        }
        *self.rd.borrow_mut().frame.borrow_mut() = None;
    }
}
