//! PDF 阅读器子模块：动态瓦片预算（R1/R3）+ R4 均匀降级状态机。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。`activate_degrade`/
//! `recover_degraded` 为私有（仅本文件 `update_tile_budget_and_degrade` 调用）。

#![allow(clippy::too_many_arguments)]

use super::super::*;

impl PdfViewer {
    /// **R1/R3 动态瓦片预算 + R4 均匀降级状态机**（每帧由 `open::ensure_window` 在调度/
    /// 淘汰前调用，含静态帧门控帧——门控帧也须推进降级计数与钉住态，否则「静态 N 帧」停在 0）。
    ///
    /// 职责三件：
    /// 1. 用与调度同源的几何（`page_visible_rect` + `visible_tile_range_axis(可见 bbox + 纵轴 TILE_MARGIN / 横轴 TILE_MARGIN_COL`
    ///    TILE_MARGIN)`）算出各可见页钉住格，写入 [`Self::tile_budget_state`]（供
    ///    [`Self::evict_tiles`] 消费：预算与钉住集同帧一致、杜绝漂移）。
    /// 2. 预算 = `max(TILE_CACHE_BYTES, 可见格数 × 单格字节 × 1.25)`、夹
    ///    [`config::pdf::TILE_CACHE_BYTES_MAX`]；未触顶 → 全钉住（R1：可见区绝不逐出）。
    /// 3. 预算触顶（可见格 >~102）→ 从**最远可见页**起把放不下的页选为 **R4 降级候选**
    ///    （静态 + 连续 [`config::pdf::DEGRADE_STATIC_FRAMES`] 帧）→ 激活
    ///    [`Self::degraded`]：清瓦片 + 退休 cap 截断 cover + 派发**均匀 0.5 密度 preview**
    ///    垫底（宁均匀不格子、内存有界、无死锁；正常路径预算够时 cap cover 照旧）。
    ///    候选/已降级页退出钉住 → `plan_tiles_in_window`/`schedule_covers` 跳过派发（无震荡）；
    ///    帧不再触顶或页滑出可见窗 → 清除降级态并自愈回 1:1。
    ///
    /// 返回本帧因降级退休的 cover 与清出的瓦片 `Arc`（调用方入 `pending_drops`）。
    pub(crate) fn update_tile_budget_and_degrade(
        &mut self,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        allow_geom_reuse: bool,
        window: &Window,
    ) -> Vec<Arc<RenderImage>> {
        // P2 R8：门控激活（GPU + FullBand + ink）时瓦片按单通道亮度编码（1BPP），单格名义
        // 字节随之 /4——动态预算按**实际 bpp** 收敛，避免「字节已除 4 而预算仍按 4BPP 估」
        // 导致预算语义错 4 倍（R8 下同一可见格数应允许 4× 更多格驻留、内存更省）。
        let nominal_per_tile = (TILE_SIZE as u64)
            * (TILE_SIZE as u64)
            * crate::recolor::tile_bytes_per_pixel(self.recolor, self.gpu_recolor); // 512²×bpp
        let demand_of = |cells: u64| {
            (cells as f64 * nominal_per_tile as f64 * config::pdf::TILE_BUDGET_KEEP_FACTOR as f64)
                as u64
        };
        let mut drops: Vec<Arc<RenderImage>> = Vec::new();
        let n = self.dims.len();
        if n == 0 || start > end || viewport_h <= 0.0 {
            self.tile_budget_state = None;
            self.degrade_frames.clear();
            self.recover_degraded();
            // 无可几何（空窗/未布局）：缓存清空（下帧从零重建，防旧 key 误命中）。
            self.budget_geom_cache = None;
            return drops;
        }
        let end = end.min(n - 1);
        let wrap_w = self.wrap_width(window, page_width);
        // ---- ①' 几何（包2 2a）：key 命中 + 调用方允许静态复用 → 直接用缓存 span/窗口，
        // 零 `visible_page_span`/`page_tile_window`（静态帧判别：pre/post 几何计数）；否则
        // 重推并把**纯几何**（span + 逐可见页瓦片窗口）写回 `budget_geom_cache`。demand/
        // mid_row 是会计派生（随当前 bpp/窗口），不入缓存、每帧重算 → 输出与全量重推
        // 逐字节恒等。----
        let key = BudgetGeomKey {
            start,
            end,
            scroll_y_bits: scroll_y.to_bits(),
            viewport_h_bits: viewport_h.to_bits(),
            page_width_bits: page_width.to_bits(),
            scale_factor_bits: scale_factor.to_bits(),
            wrap_w_bits: wrap_w.to_bits(),
            paged: self.paged_mode_active(),
        };
        let reuse = allow_geom_reuse && self.budget_geom_cache.as_ref().is_some_and(|c| c.key == key);
        let (v_first, v_last, pin_windows) = if reuse {
            let c = self.budget_geom_cache.as_ref().unwrap();
            (c.vis_span.0, c.vis_span.1, c.pin_windows.clone())
        } else {
            // 整窗可见扫描（帧头一次，与 update_nav_jump 共用同一值）。
            let vis_span = if viewport_h > 0.0 {
                self.visible_page_span(start, end, scroll_y, viewport_h, page_width, window)
            } else {
                (None, None)
            };
            let (vf, vl) = vis_span;
            let mut pw: Vec<(usize, (u32, u32, u32, u32))> = Vec::new();
            if let (Some(f), Some(l)) = (vf, vl) {
                let l = l.min(n - 1);
                for page in f..=l {
                    // B 线：钉住几何/密度走页卡显示尺寸（分页 = paged_display_rect、连续 =
                    // page_width），与 schedule/evict 共用 `page_tile_window` 单一几何链
                    // （K153，disp_h 同一真源）。
                    let Some((_, _, _, _, _, (r0, c0, r1, c1))) = self.page_tile_window(
                        page,
                        scroll_y,
                        viewport_h,
                        page_width,
                        wrap_w,
                        scale_factor,
                    ) else {
                        continue;
                    };
                    pw.push((page, (r0, c0, r1, c1)));
                }
            }
            self.budget_geom_cache = Some(BudgetGeomCache {
                key,
                vis_span,
                pin_windows: pw.clone(),
            });
            (vf, vl, pw)
        };
        // ① 各可见页钉住几何（页 → (格数, 行中心)）：从几何产出（缓存复用 or 本帧重推）
        // 重建 pins（demand 按当前 bpp、mid_row/window 纯几何派生），会计与降级全链照常。
        let (Some(vis_first), Some(vis_last)) = (v_first, v_last) else {
            self.tile_budget_state = Some(TileBudgetState {
                budget: TILE_CACHE_BYTES,
                center: (start + end) / 2,
                pinned: HashSet::new(),
                mid_rows: HashMap::new(),
            });
            self.degrade_frames.clear();
            self.recover_degraded();
            return drops;
        };
        let vis_last = vis_last.min(n - 1);
        let center_vis = (vis_first + vis_last) / 2;
        #[derive(Clone, Copy)]
        struct Pin {
            demand: u64,
            mid_row: u32,
            /// 瓦片窗口 `(r0, c0, r1, c1)`：loop1 算一次、钉住枚举两处复用——原实现
            /// 在逐页 loop1 + 钉住 loop（未触顶/触顶两支）各调一次 `page_tile_window`
            /// = 每可见页 2-3 次同参重复求值（帧内同参去重，包1 1c，字节不变）。
            window: (u32, u32, u32, u32),
        }
        let mut pins: Vec<(usize, Pin)> = Vec::with_capacity(pin_windows.len());
        for (page, (r0, c0, r1, c1)) in pin_windows {
            let cells = (r1 - r0 + 1) as u64 * (c1 - c0 + 1) as u64;
            pins.push((
                page,
                Pin {
                    demand: demand_of(cells),
                    mid_row: (r0 + r1) / 2,
                    window: (r0, c0, r1, c1),
                },
            ));
        }
        // ② 未触顶：全钉住（预算自动包住钉住集 ≤ 1.25×），清一切降级态。
        //    硬顶可被测试钩子覆写（`tile_budget_cap_override` → 构造「预算触顶」场景）。
        let max_budget = self
            .tile_budget_cap_override
            .unwrap_or(config::pdf::TILE_CACHE_BYTES_MAX);
        let total_requested = pins.iter().map(|&(_, p)| p.demand).sum::<u64>();
        if total_requested <= max_budget {
            let mut pinned = HashSet::new();
            let mut mid_rows = HashMap::new();
            for &(page, pin) in &pins {
                mid_rows.insert(page, pin.mid_row);
                let (r0, c0, r1, c1) = pin.window;
                for row in r0..=r1 {
                    for col in c0..=c1 {
                        pinned.insert((page, row, col));
                    }
                }
            }
            self.tile_budget_state = Some(TileBudgetState {
                budget: total_requested.max(TILE_CACHE_BYTES),
                center: center_vis,
                pinned,
                mid_rows,
            });
            self.degrade_frames.clear();
            self.recover_degraded();
            return drops;
        }
        // ③ 触顶：从最远可见页起，放不下的页 → R4 降级候选/已降级（它们退出钉住、不占预算）。
        let mut order: Vec<(usize, Pin)> = pins.clone();
        order.sort_by_key(|&(p, _)| {
            core::cmp::Reverse((p as i64 - center_vis as i64).unsigned_abs())
        });
        let mut remaining = max_budget;
        let mut sharp: HashSet<usize> = HashSet::new();
        for &(page, pin) in &order {
            if self.degraded.contains(&page) {
                continue; // 已降级页不占预算、保持降级（稳定不抖动）
            }
            if pin.demand > remaining {
                continue; // 放不下 → 候选（连续静态 N 帧后激活降级）
            }
            remaining -= pin.demand;
            sharp.insert(page);
        }
        let static_ok = !self.zoom_armed && !self.speed_state.is_fast();
        // 候选页 = 可见页 ∩ 非 sharp ∩ 非已降级（已降级保持）。
        let candidate_set: HashSet<usize> = pins
            .iter()
            .map(|&(p, _)| p)
            .filter(|p| !sharp.contains(p) && !self.degraded.contains(p))
            .collect();
        if static_ok {
            for &page in &candidate_set {
                let e = self.degrade_frames.entry(page).or_insert(0);
                *e = e.saturating_add(1);
                if *e >= config::pdf::DEGRADE_STATIC_FRAMES {
                    drops.extend(self.activate_degrade(page, page_width, scale_factor));
                }
            }
            // 计数只保留候选页（已激活的移走、非候选/滑出可见窗的清除）。
            self.degrade_frames.retain(|p, _| candidate_set.contains(p));
        } else {
            self.degrade_frames.clear(); // 运动中不推进降级计数
        }
        // 钉住集 = sharp 可见页的格子；预算 = sharp 需求之和（≤ 硬顶）。
        let sharp_demand = pins
            .iter()
            .filter(|&(p, _)| sharp.contains(p))
            .map(|&(_, pin)| pin.demand)
            .sum::<u64>();
        let mut pinned = HashSet::new();
        let mut mid_rows = HashMap::new();
        for &(page, pin) in &pins {
            if !sharp.contains(&page) {
                continue;
            }
            mid_rows.insert(page, pin.mid_row);
            let (r0, c0, r1, c1) = pin.window;
            for row in r0..=r1 {
                for col in c0..=c1 {
                    pinned.insert((page, row, col));
                }
            }
        }
        self.tile_budget_state = Some(TileBudgetState {
            budget: sharp_demand.max(TILE_CACHE_BYTES).min(max_budget),
            center: center_vis,
            pinned,
            mid_rows,
        });
        drops
    }

    /// R4 降级激活：把页 `page` 从「1:1 瓦片」切到「**均匀 0.5 密度 preview**」——
    /// 清空该页瓦片（不再显示、不再派发、立即回内存）、退休 cap 截断 cover（render 侧判等
    /// 失败 → `cover_now=false` → settle 门控对部分瓦片整帧禁用 → 屏显整页统一底图，
    /// **宁均匀不格子**）、并派发一版 0.5 密度 preview 作垫底（复用
    /// [`config::pdf::PREFETCH_COVER_DENSITY`] 机制/几何：`request_render_preview` →
    /// `slot.prefetch_cover`）。preview 不可负担（病理性超大页）→ 放弃降级（保持 cap cover
    /// 均匀底，虽糊但非格子、内存有界）。返回被线下/退休的位图（调用方入 `pending_drops`）。
    fn activate_degrade(
        &mut self,
        page: usize,
        _page_width: f32,
        scale_factor: f32,
    ) -> Vec<Arc<RenderImage>> {
        let mut drops = Vec::new();
        let dim = self.dims[page];
        let cscale = cover_scale(dim, self.page_card_display_w(page), scale_factor);
        let pscale =
            (cscale * config::pdf::PREFETCH_COVER_DENSITY).min(config::pdf::COVER_SCALE_CAP);
        // 0.5 preview 都渲不动（病理性超大页）→ 放弃降级（保持现状，宁糊不空）。
        if !cover_affordable(dim, pscale) {
            return drops;
        }
        self.degraded.insert(page);
        self.degrade_frames.remove(&page);
        {
            let slot = &mut self.slots[page];
            // 清瓦片：从 1:1 供给撤下（不显示、不再派发），内存立即释放。
            let bytes = slot.tile_bytes;
            slot.tile_bytes = 0;
            self.tile_bytes = self.tile_bytes.saturating_sub(bytes);
            for (_, ts) in slot.tiles.drain() {
                drops.push(ts.image);
            }
            // 退休 cap 截断 cover：render 侧判等失败 → settle 门控「宁糊不混」统一底图生效。
            if let Some(old) = slot.cover.take() {
                drops.push(old);
            }
            slot.cover_scale = 0.0;
        }
        // 派发均匀 0.5 底（已有同密度 preview/在途则不重复派）。不设 `pending_cover` 守卫：
        // 在途 cap cover 结果到达时会被 `collect_cover_results` 的 degraded 守卫丢弃，双在途
        // 无害（preview 才是降级页的唯一底图）。
        let has_preview = self.slots[page]
            .prefetch_cover
            .as_ref()
            .is_some_and(|_| (self.slots[page].prefetch_cover_scale - pscale).abs() <= 1e-4);
        if !has_preview
            && !self.pending_prefetch_cover.contains_key(&page)
            && let Some(worker) = self.worker.clone()
        {
            let rx = worker.request_render_preview(
                self.doc_id,
                RenderRequest {
                    page,
                    scale: pscale,
                },
                self.nav_gen,    // L2.2 enqueue-n_gen（世代语义不变）
                self.zoom_epoch, // Z2：发送时打戳当前缩放世代
            );
            self.obs.raster_reqs += 1;
            self.obs.prefetch_reqs += 1; // F4 观测计数（降级 preview 与走廊同计通道，预算语义一致）
            self.pending_prefetch_cover
                .insert(page, (pscale, self.nav_gen, rx));
        }
        drops
    }

    /// 清退所有降级页（帧未触顶 / 无可见页时调）：把 `self.degraded` 逐页复原
    /// （瓦片由常态调度重新派发、封面可重派 → 恢复 1:1）。只遍历小的降级集，O(降级数)；
    /// 降级页的瓦片/封面已在 activate 时清空，此处仅复位状态标记让调度恢复供给，
    /// 残留的 0.5 preview 底图由既有走廊预算/封面到位逻辑自然下线。
    fn recover_degraded(&mut self) {
        self.degraded.clear();
    }
}
