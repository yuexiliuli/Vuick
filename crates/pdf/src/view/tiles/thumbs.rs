//! PDF 阅读器子模块：网格（Grid）缩略图通道（wave3）——独立缓存 + 行带虚拟化调度 + 逐出。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。

#![allow(clippy::too_many_arguments)]

use super::super::*;
use crate::pdf::parser::grid_bucket_width;

impl PdfViewer {
    // ---- 网格视图（Grid）缩略图通道（wave3）：独立缓存 + 行带虚拟化调度 ----

    /// 网格模式在途缩略图派发：仅对**可视行带 ±[`GRID_ROW_BUFFER`] 行**（与渲染
    /// `grid_visible_range` 同一几何）内「无**当前桶**就绪图、又无在途」的页派发，带内按
    /// **距可视中心行距离近优先**（次 key 页下标）排序。**双档分支**（本线低清快速档）：
    /// - **风暴期**（[`PdfViewer::grid_storm`]）：只对「**完全无图**（无全清/低清/旧桶桥）
    ///   且不在途」的页派 **Quick**（`grid_quick_target_px` 钳低栅格宽，面积 ↓4× ⇒ pdfium
    ///   ≈4× 快），预算 [`config::pdf::GRID_QUICK_PREFETCH_INFLIGHT`]/帧——已有任何图
    ///   （含旧桶桥）的页快滚期不碰；
    /// - **idle 期**：两段式升级——先以低清档把带内「完全无图」页整带铺满（预算
    ///   [`config::pdf::GRID_QUICK_PREFETCH_INFLIGHT`]/帧，首屏立即可见），再对「已有低清/
    ///   旧桶桥」页补派全清（预算 [`config::pdf::GRID_PREFETCH_INFLIGHT`]/帧）替换桥。
    ///
    /// 升级期间低清/旧桶图保留作桥，Full 到达由 `collect_grid_results` 替换 + `pending_drops`
    /// 释放（桥语义既有无需改）。卡宽 = `grid_card_width()`（derived from `grid_zoom`）；
    /// worker 按 [`config::pdf::GRID_BUCKET_PX`] 分桶缓存（
    /// `grid_bucket_width(卡宽×scale)` 与 worker 渲染宽同口径），同桶复用不重栅。
    /// stale（旧桶/低清）就绪图**不算当前桶就绪**——idle 期照常重派全清以替换（跨桶缩放
    /// 保留旧图作桥，见 `reset_grid_dispatch_for_zoom_bucket`；R-D 语义）。
    /// `nav_gen`/`zoom_epoch` 打戳同既有占位请求（L2.2/Z2 enqueue 姿势）。
    pub(crate) fn schedule_grid_thumbs(&mut self, window: &Window) {
        if self.dims.is_empty() {
            return;
        }
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let (vw, vh) = self.grid_viewport(window);
        let layout = grid_layout(
            self.grid_layout_dims(),
            self.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        let offset = f32::from(-self.grid_scroll.offset().y);
        let Some((start, end)) = grid_visible_range(&layout, offset, vh) else {
            self.obs.grid_dispatch_order.clear();
            return;
        };
        // A′ 本线 B：idle 路径 = **页升序（自上而下、行内左→右）排队列**——配合 worker 单
        // 线程 FIFO（pdf_core/parser.rs pop_front）与 `collect_grid_results` 到即上屏 → 网格
        // 卡按页序级联填充波（Folio 有序入场对齐）；`start..=end` 本就升序，直接 min 排序即
        // 原序。仍受各档每帧预算限量、仅带内（[`grid_visible_range`] 同一几何）。
        // 风暴期额外叠加**方向感知超前**（本批杠杆）：派发中心沿滚动方向外移
        // [`GRID_STORM_AHEAD_ROWS`] 行——下滚（[`PdfViewer::grid_scroll_dir`]=+1）先补下方
        // 前向大行号页、上滚先补上方前向小行号页，同方向内仍距超前中心近优先；落后方向
        // 页被排到最后（随风暴再滚出带，由保留窗保活，不占用前向预取预算）。
        let center = (start + end) / 2;
        let mut band_pages: Vec<usize> = (start..=end).collect();
        if self.grid_storm && self.grid_scroll_dir != 0 {
            let n = self.dims.len().max(1) as isize;
            let ahead_span = (layout.cols as isize).saturating_mul(GRID_STORM_AHEAD_ROWS as isize);
            let ahead_center = (center as isize
                + (self.grid_scroll_dir as isize).saturating_mul(ahead_span))
            .clamp(0, n - 1) as usize;
            band_pages.sort_by_key(|&i| (i.abs_diff(ahead_center), i));
        } else {
            // 本线 B：页升序（= 自上而下、行内左→右）确定性级联——风暴外的入场/静止路径
            // 一律按页序排（原「距可视中心优先」排序不再用于 idle 路径；风暴分支单列在上）。
            band_pages.sort_unstable();
        }
        self.obs.grid_dispatch_order.clear();
        // 全清/低清两档的 view 侧分桶统一沿用既有口径 `grid_bucket_width(请求卡宽)`（逻辑
        // 卡宽、scale-blind，与 worker 内部 `卡宽×scale` 的渲染宽解耦——view 侧 bucket 只是
        // 「当前全清桶 vs 低清/旧桶桥」的判别标签）。低清档传给 worker 的卡宽 `quick_card`：
        // worker 内部 ×scale 即渲染 `quick_px = grid_quick_target_px(卡宽×scale)`（面积 ↓4×）。
        let full_card = self.grid_card_width();
        let full_bucket = grid_bucket_width(full_card);
        let scale = self.scale_factor.max(1.0);
        let full_px = full_card * scale;
        let quick_px = grid_quick_target_px(full_px);
        let quick_card = quick_px / scale;

        if self.grid_storm {
            // ⚡ 风暴分支：只补「完全无图」页的低清图（已有任何图的页不碰），预算抬到
            // GRID_QUICK_PREFETCH_INFLIGHT（低清栅格便宜，快滚期多落几张无洪起风险）。
            let mut budget = config::pdf::GRID_QUICK_PREFETCH_INFLIGHT;
            if grid_bucket_width(quick_card) == full_bucket {
                // 病态小卡宽退化：低清与全清同桶（无收益）→ 直接派全清。正常网格卡宽
                // ≥150px 不触发（低清 1/2 档落不同桶）；窄视口 9 列缩小档（卡宽 ~62px）
                // 或极端 target 过小时两档同桶，退化直派全清即可（不 panic，静默降级）。
                for i in band_pages {
                    if budget == 0 {
                        break;
                    }
                    if self.pending_grid.contains_key(&i) || self.grid_thumbs.contains_key(&i) {
                        continue;
                    }
                    let rx = worker.request_grid(
                        self.doc_id,
                        i,
                        full_card,
                        self.scale_factor,
                        self.grid_gen,
                        self.zoom_epoch,
                    );
                    self.pending_grid.insert(i, (self.grid_gen, full_card, rx));
                    self.obs.grid_dispatch_order.push(i);
                    budget -= 1;
                }
            } else {
                for i in band_pages {
                    if budget == 0 {
                        break;
                    }
                    if self.pending_grid.contains_key(&i) || self.grid_thumbs.contains_key(&i) {
                        continue;
                    }
                    // A5：读侧封面已服务网格卡密度（更锐/等效）→ 风暴期不派 QUICK 降档——
                    // 其读侧桥本就比 QUICK 清晰（凡有图即上屏），QUICK 到达反把桥替换成糊。
                    if self.grid_cover_serves_grid_density(i) {
                        continue;
                    }
                    let rx = worker.request_grid(
                        self.doc_id,
                        i,
                        quick_card,
                        self.scale_factor,
                        self.grid_gen,
                        self.zoom_epoch,
                    );
                    self.pending_grid.insert(i, (self.grid_gen, quick_card, rx));
                    self.obs.grid_dispatch_order.push(i);
                    budget -= 1;
                }
            }
            return;
        }

        // 🐢 idle 分支：**两段式「低清铺满 → 全清升级」**（批G1 首屏优化）——进入网格/划入
        // 新带先以**低清档**（[`grid_quick_target_px`]，面积 1/4 ⇒ 栅格 ROP 部分 ≈4× 快；
        // **注意** image 重档受「整图解码」主导、低清不省解码，实测仅 ~1.2×，见批G1 探针
        // `grid_first_screen_band_timing_g1` 的 sync 行）把带内「完全无图」页整带铺满、立即可见
        // （首张低清 ~90ms 落位，text 档≈4×），随后 idle 预算逐张升级全清替换（低清/旧桶图
        // 作桥保留，由 `collect_grid_results` 替换释放）。
        // 低清与全清同桶（病态小卡宽退化无收益）→ 直接派全清（既有单段行为不截断升级）。
        if grid_bucket_width(quick_card) != full_bucket {
            // 段 A：低清铺满——带内「完全无图（无任何桶）」页派低清，预算
            // GRID_QUICK_PREFETCH_INFLIGHT/帧（与风暴分支同款预算：低清便宜可多落几张）。
            let mut quick_budget = config::pdf::GRID_QUICK_PREFETCH_INFLIGHT;
            for &i in &band_pages {
                if quick_budget == 0 {
                    break;
                }
                if self.pending_grid.contains_key(&i) || self.grid_thumbs.contains_key(&i) {
                    continue;
                }
                // A5：读侧封面已服务网格卡密度 → 段A 不派 QUICK（不进网格降档）——保持读侧
                // 更锐桥显示，下方段B 按「桥」直接派 FULL 建网格缓存（防跳过页永不进缓存）。
                if self.grid_cover_serves_grid_density(i) {
                    continue;
                }
                let rx = worker.request_grid(
                    self.doc_id,
                    i,
                    quick_card,
                    self.scale_factor,
                    self.grid_gen,
                    self.zoom_epoch,
                );
                self.pending_grid.insert(i, (self.grid_gen, quick_card, rx));
                self.obs.grid_dispatch_order.push(i);
                quick_budget -= 1;
            }
            // 段 B：全清升级——带内「已有图（低清/旧桶桥）」页派全清替换（预算
            // GRID_PREFETCH_INFLIGHT、中心优先）；完全无图页留给段 A（下帧补低清铺满），
            // 已有当前全清桶图 → 复用跳过（同桶不重取，R-D 之外的事；低清/旧桶图只作桥
            // 回退且**仍要重派**全清替换桥——R-D：不因桥存在而跳过）。
            let mut full_budget = config::pdf::GRID_PREFETCH_INFLIGHT;
            for &i in &band_pages {
                if full_budget == 0 {
                    break;
                }
                if self.pending_grid.contains_key(&i) {
                    continue;
                }
                let bridge = match self.grid_thumbs.get(&i) {
                    Some(t) => t.bucket != full_bucket,
                    // A5：段A 守卫跳过的「读侧已有更锐 cover」页 → `grid_thumbs` 缺席但读侧
                    // 底图桥有图 → 仍视作「桥 → 派 FULL 建网格缓存（期间读侧更锐桥显示）」，
                    // 防「跳过 QUICK 的页永不进网格缓存」（冷页照旧 QUICK→FULL 两段式）。
                    None => self.grid_slot_base(i).is_some(),
                };
                if !bridge {
                    continue;
                }
                let rx = worker.request_grid(
                    self.doc_id,
                    i,
                    full_card,
                    self.scale_factor,
                    self.grid_gen,
                    self.zoom_epoch,
                );
                self.pending_grid.insert(i, (self.grid_gen, full_card, rx));
                self.obs.grid_dispatch_order.push(i);
                full_budget -= 1;
            }
        } else {
            // 病态退化：低清与全清同桶（无收益）→ 直派全清（既有行为）。
            let mut budget = config::pdf::GRID_PREFETCH_INFLIGHT;
            for &i in &band_pages {
                if budget == 0 {
                    break;
                }
                if self.pending_grid.contains_key(&i) {
                    continue;
                }
                if let Some(t) = self.grid_thumbs.get(&i)
                    && t.bucket == full_bucket
                {
                    continue;
                }
                let rx = worker.request_grid(
                    self.doc_id,
                    i,
                    full_card,
                    self.scale_factor,
                    self.grid_gen,
                    self.zoom_epoch,
                );
                self.pending_grid.insert(i, (self.grid_gen, full_card, rx));
                self.obs.grid_dispatch_order.push(i);
                budget -= 1;
            }
        }
    }

    /// 网格在途缩略图回收：worker 回传 BGRA → `grid_thumbs[i]` 入槽（同『缩略图』包装姿势，
    /// `wrap_render_image` 按 `luma` 选 BGRA/R8 路径）。替换旧图时旧纹理经 `pending_drops`
    /// 显式下线。失败（`None`）不拉黑——后续帧预算内自然重派。返回是否有新卡图入槽。
    /// **按请求分桶打戳**：低清/全清两档在途并存（`pending_grid` 值带**请求时传的卡宽**，
    /// 既有 view 侧口径 `grid_bucket_width(卡宽)`），不能像旧单档那样按「当前全清桶」统一
    /// 打戳——低清在途被错标成全清桶会破坏「桥 + idle 升级」语义（R4 修正，本线低清档）。
    pub(crate) fn collect_grid_results(&mut self) -> bool {
        // 逐条收集（保留每条在途请求的请求卡宽以按请求分桶）；跨桶缩放清 `pending_grid`
        // （含低清在途）后 worker 回传 send 静默失败，无泄漏。
        let mut finished: Vec<(usize, f32, Option<RenderResult>)> = Vec::new();
        let mut done: Vec<usize> = Vec::new();
        for (i, (_, req_card, rx)) in self.pending_grid.iter_mut() {
            if let Ok(res) = rx.try_recv() {
                finished.push((*i, *req_card, res));
                done.push(*i);
            }
        }
        for i in done {
            self.pending_grid.remove(&i);
        }
        let mut any = false;
        for (i, req_card, res) in finished {
            let Some(res) = res else {
                continue;
            };
            // 字节账（本批「字节账+预算」杠杆）：按位图 w×h×bpp 派生（BGRA 4BPP / luma R8
            // 1BPP，与 `RenderResult` 同口径），入槽计加、替换/逐出/清空计减（见
            // `evict_grid_thumbs`/`clear_grid_resources`）。低清档 1/4 面积 → 计账小，
            // 与全清档并存的桥图也如实计账（全额驻留的真实内存）。
            let bytes = (res.width as u64)
                .saturating_mul(res.height as u64)
                .saturating_mul(if res.luma { 1 } else { 4 });
            if let Ok(img) =
                crate::pdf::wrap_render_image(res.bgra, res.width, res.height, res.luma)
            {
                let bucket = grid_bucket_width(req_card);
                let thumb = GridThumb {
                    bucket,
                    image: img,
                    bytes,
                };
                if let Some(old) = self.grid_thumbs.insert(i, thumb) {
                    self.pending_drops.push(old.image);
                    // 替换旧图（同页桥→新桶/低清→全清）：先减旧后加新，净差 = 新 − 旧。
                    self.grid_bytes = self.grid_bytes.saturating_sub(old.bytes);
                }
                self.grid_bytes = self.grid_bytes.saturating_add(bytes);
                any = true;
            }
        }
        any
    }

    /// 网格缩略图淘汰（C 保活 + 字节预算双闸）：**可见行带（[`grid_visible_range`]，可见行
    /// ±[`GRID_ROW_BUFFER`]）钉住不可逐**；带外在**保留窗**（[`grid_keep_range`]，带外再各
    /// 扩 [`GRID_KEEP_ROWS`] 行，含上一帧带位）内已就绪卡**保留**——滚动把卡带出可视带后
    /// 不立即释放，回看直接复用（滚回即显、零重载）。超保留窗的陈旧卡按「距可视中心行
    /// 距离」由远及近逐「最远者」（转 `pending_drops` 下帧 `drop_image` 下线）；带外在途
    /// 请求：保留窗内**不弃**（滚回即显），超窗连同结果通道一并丢弃（worker 回传 send
    /// 静默失败，无泄漏）。无可见带（视口在内容外 / 空文档）→ 全部回收。
    /// **字节预算第二闸（本批「字节账+预算」杠杆）**：`grid_bytes` 超
    /// [`config::pdf::GRID_VIEW_BUDGET_BYTES`] 时，在保留窗外再按「距可视中心最远」逐出
    /// **可视带外**的卡直到回落预算内（可视带永不逐）——与保留窗并存语义合并：保留窗先
    /// 满足「回看零重载」，字节闸只在超大文档/双桶并存的极端驻留下兜底收紧（对 ~87 页
    /// 夹具与常规网格预算内不触发，保留窗行为不变）。结构上有界：驻留 = 可视带 + 2 行
    /// 保留窗 + 96MB 字节闸。
    pub(crate) fn evict_grid_thumbs(&mut self, window: &Window) {
        if self.dims.is_empty() {
            self.clear_grid_resources();
            return;
        }
        let (vw, vh) = self.grid_viewport(window);
        let layout = grid_layout(
            self.grid_layout_dims(),
            self.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            vw,
        );
        let offset = f32::from(-self.grid_scroll.offset().y);
        let band = grid_visible_range(&layout, offset, vh);
        let Some((start, end)) = band else {
            self.clear_grid_resources();
            return;
        };
        let keep = grid_keep_range(&layout, offset, vh);
        let Some((k_start, k_end)) = keep else {
            self.clear_grid_resources();
            return;
        };
        // 保留窗内在途请求不弃（滚回即显，零重载）；超保留窗的在途一并丢弃（结果作废）。
        self.pending_grid.retain(|&p, _| p >= k_start && p <= k_end);
        if !self.grid_thumbs.is_empty() {
            // 闸 1（保留窗）：超保留窗按「距可视中心行距」从远到近逐出（结构性有界）。
            let center = (start + end) / 2;
            let mut stale: Vec<usize> = self
                .grid_thumbs
                .keys()
                .copied()
                .filter(|&p| p < k_start || p > k_end)
                .collect();
            stale.sort_by_key(|&p| std::cmp::Reverse(p.abs_diff(center)));
            for p in stale {
                if let Some(t) = self.grid_thumbs.remove(&p) {
                    self.pending_drops.push(t.image);
                    self.grid_bytes = self.grid_bytes.saturating_sub(t.bytes);
                }
            }
            // 闸 2（字节预算）：仍超预算 → 逐「可视带外距中心最远」直到回落预算内。
            // 可视带内（[start, end]）永逐不出；保留窗当卡在可视带外但预算紧张时也让位
            // （超大文档才触发；常规文档整本 <96MB，本闸不动作，保留窗语义不受影响）。
            if self.grid_bytes > config::pdf::GRID_VIEW_BUDGET_BYTES {
                let mut candidates: Vec<usize> = self
                    .grid_thumbs
                    .keys()
                    .copied()
                    .filter(|&p| p < start || p > end)
                    .collect();
                candidates.sort_by_key(|&p| std::cmp::Reverse(p.abs_diff(center)));
                for p in candidates {
                    if self.grid_bytes <= config::pdf::GRID_VIEW_BUDGET_BYTES {
                        break;
                    }
                    if let Some(t) = self.grid_thumbs.remove(&p) {
                        self.pending_drops.push(t.image);
                        self.grid_bytes = self.grid_bytes.saturating_sub(t.bytes);
                    }
                }
            }
        }
    }

    /// 网格**跨桶缩放**专用：**保桶清在途**——`grid_thumbs` 旧桶卡图（全清/低清/旧桶桥）
    /// 全部**保留**作桥（渲染回退以 CSS 拉伸铺满新卡盒，杜绝整屏占位白闪），只丢弃
    /// `pending_grid` 在途请求（全清与低清一并；其结果属旧分桶，作废；连同通道一并 drop，
    /// worker send 静默失败无泄漏）。与 teardown 的 [`Self::clear_grid_resources`]（真全清 +
    /// 纹理下线）语义分离：后者保留给退出网格 / 文档重载 / 关档 / 全退，本入口只在
    /// Ctrl+滚轮跨分桶缩放时调。每页 thumb 只存一条（旧桶图被新桶结果替换，不累积），
    /// 无记忆涌涨。
    pub(crate) fn reset_grid_dispatch_for_zoom_bucket(&mut self) {
        self.pending_grid.clear();
        // 2026-12-01 修复：跨桶新会话 → 通知 worker 移除风暴窗（旧窗区间对新分桶/新卡宽不再
        // 成立，防误丢派发）。
        if let Some(w) = self.worker.clone() {
            w.set_grid_storm_window(self.doc_id, None);
        }
    }

    /// Path-K B6（P1）**退出网格缓存紧凑（保留）**：退出网格**不复位** `grid_thumbs`/
    /// `grid_bytes`——重入直接命中缓存零重派（Folio 网格 LRU 保留）。只做两件事：
    /// - **按退出时可视带 ±[`GRID_KEEP_ROWS`] 行**（`grid_keep_range`，`grid_scroll`
    ///   bounds()/offset 复算，与 `evict_grid_thumbs` 保留窗同式）把**窗外**卡逐出；
    /// - 逐出仅当 `grid_bytes` 超 [`config::pdf::GRID_VIEW_BUDGET_BYTES`]（复用 evict 第二闸
    ///   语义：按距可视中心最远先逐）——常规文档整本 < 预算、保留窗全部卡驻留，滚回再入
    ///   零重栅。
    ///
    /// 网格滚动**未布局**（bounds=0，首帧前/冷启动进网格即退）→ 无几何可判、**全留跳过**。
    /// 在途请求退出即清（结果不落显示）+ 风暴窗移除（同 `clear_grid_resources` 现有）。
    pub(crate) fn compact_grid_cache(&mut self) {
        if f32::from(self.grid_scroll.bounds().size.height) <= 0.0 {
            // 未布局：全留跳过（保留逐出预算下半场由 `evict_grid_thumbs` 兜底）；在途/风暴
            // 照清（退出网格 = 新会话）。
            self.pending_grid.clear();
            if let Some(w) = self.worker.clone() {
                w.set_grid_storm_window(self.doc_id, None);
            }
            return;
        }
        let bw = f32::from(self.grid_scroll.bounds().size.width).max(1.0);
        let bh = f32::from(self.grid_scroll.bounds().size.height).max(1.0);
        let layout = grid_layout(
            self.grid_layout_dims(),
            self.grid_card_width(),
            GRID_GAP,
            GRID_PADDING,
            bw,
        );
        let offset = f32::from(-self.grid_scroll.offset().y);
        let Some((k_start, k_end)) = grid_keep_range(&layout, offset, bh) else {
            // 视口在内容外/空布局：无保留窗可判 → 全留（重建后仍可复用）；在途/风暴照清。
            self.pending_grid.clear();
            if let Some(w) = self.worker.clone() {
                w.set_grid_storm_window(self.doc_id, None);
            }
            return;
        };
        // 字节预算第二闸（同 evict_grid_thumbs 闸 2）：超预算才把「保留窗外距可视中心最远」
        // 逐出到回落预算内（可视带 + 保留窗永不逐）。常规文档不触发，保留窗行为不变。
        if self.grid_bytes > config::pdf::GRID_VIEW_BUDGET_BYTES {
            let center = k_start + (k_end - k_start) / 2;
            let mut candidates: Vec<usize> = self
                .grid_thumbs
                .keys()
                .copied()
                .filter(|&p| p < k_start || p > k_end)
                .collect();
            candidates.sort_by_key(|&p| std::cmp::Reverse(p.abs_diff(center)));
            for p in candidates {
                if self.grid_bytes <= config::pdf::GRID_VIEW_BUDGET_BYTES {
                    break;
                }
                if let Some(t) = self.grid_thumbs.remove(&p) {
                    self.pending_drops.push(t.image);
                    self.grid_bytes = self.grid_bytes.saturating_sub(t.bytes);
                }
            }
        }
        // 退出网格：在途请求清（结果不落显示）+ 风暴窗移除（同 clear 现有，新会话几何）。
        self.pending_grid.clear();
        if let Some(w) = self.worker.clone() {
            w.set_grid_storm_window(self.doc_id, None);
        }
    }

    /// 清空全部网格缩略图与在途请求（**重载 / 关档 / 全退** 共用；退出网格由
    /// [`Self::compact_grid_cache`] 接管——保留缓存重入零重派）：卡图全部转 `pending_drops`
    /// 下帧集中 `drop_image` 下线，在途通道丢弃。
    pub(crate) fn clear_grid_resources(&mut self) {
        // S2：旋转动画随网格资源一并清（退出网格/结构性重载/释放；动画纹理转 pending_drops）。
        self.clear_grid_rotate_anim();
        if !self.grid_thumbs.is_empty() {
            let thumbs: Vec<Arc<RenderImage>> =
                self.grid_thumbs.drain().map(|(_, t)| t.image).collect();
            self.pending_drops.extend(thumbs);
        }
        self.pending_grid.clear();
        self.grid_bytes = 0;
        // 2026-12-01 修复：退出网格 = 新会话 → 通知 worker 移除风暴窗（旧窗区间在下次进入
        // 网格/再风暴前不成立，防新派发被旧窗误 drop）。
        if let Some(w) = self.worker.clone() {
            w.set_grid_storm_window(self.doc_id, None);
        }
    }
}