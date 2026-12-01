//! PDF 阅读器子模块：空闲预取走廊（F4）+ 跳变/缩放低清底图派发 + 走廊封面回收。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。`dispatch_jump_preview_base`
//! 为私有（仅本文件 `maybe_dispatch_jump_covers` 调用）。

#![allow(clippy::too_many_arguments)]

use super::super::*;

impl PdfViewer {
    // ---- F4 空闲预取走廊（WPS「好像全部已加载」的来源）----

    /// F4/B 守卫化走廊预取入口：仅当「四个主在途队列全空」（真正的空闲/清尾帧）才派发走廊
    /// 封面。Idle/Slow 清尾帧与 idle 静置帧共用本入口——正是「最后一帧工作清空后泵仍须续出
    /// 几帧把走廊填掉」的关键：非 idle 路径在队尾调用本方法，派发在途即让 `pump_still_needed`
    /// 保持 true，泵继续驱动 idle 帧直到走廊填满/预算。
    /// **L3.1 走廊重武装**：不再直接因 `prev_fast` 拒派——高速平移（VeryFast→Fast 交界、各主
    /// 队列恰好排空的帧）也能补 0.5 密度廊封面，让新进视口页在高速期就有低清底图（WPS
    /// 「好像全部已加载」的观感在高速带也成立）；只要任一主队列有在途即仍拒派（不抢栅格化
    /// 带宽）。速度越高窗口越大的收缩由 [`prefetch_corridor`] 的 M(v) 与 [`evict_prefetch_covers`]
    /// 的 40MB 预算兜底，不会因放开 `prev_fast` 而失控。
    pub(crate) fn maybe_prefetch_corridor(
        &mut self,
        vis_first: usize,
        page_width: f32,
        scale_factor: f32,
    ) {
        if !self.pending_tiles.is_empty()
            || !self.pending_cover.is_empty()
            || !self.pending_mid.is_empty()
            || !self.pending_thumb.is_empty()
        {
            return;
        }
        self.prefetch_corridor(vis_first, page_width, scale_factor);
    }

    /// L3.2：**走廊窗口随速度扩大**——M(v)=clamp(round(v/平均页高)+1, [`PREFETCH_COVER_MARGIN`],
    /// [`PREFETCH_COVER_MARGIN_MAX`])，滑窗 [vis±M(v)]。高速平移（VeryFast，单帧穿越多页）期
    /// 走廊不可能只用基线 [vis±2] 盖住「一次平移 4+ 页」，按速度把滑窗拉大；`v` 由
    /// [`Self::scroll_velocity`]（px/帧 EMA）给出，「平均页高」用 `total_height/页数` 近似
    /// （含间隙/边距，只作速度→页数的除法量纲）。v=0（idle）→ M 回落到基线 2，既有 idle
    /// 走廊语义/回归（`idle_prefetch_corridor` 的 [vis±2] 断言）不变。预算仍由
    /// [`PREFETCH_COVER_BUDGET_BYTES`]=40MB LRU + [`PRE_FETCH_COVER_INFLIGHT`]=2/帧封顶——
    /// 扩张只影响「先派哪个/留哪个」，不改变总占用。
    pub(crate) fn corridor_margin(&self) -> usize {
        let n = self.dims.len();
        let avg_page_h = if n > 0 && self.total_height > 0.0 {
            self.total_height / n as f32
        } else {
            PAGE_WIDTH // 兜底：未知布局时用页宽近似
        };
        let v = self.scroll_velocity;

        ((v / avg_page_h).round() as isize + 1)
            .max(config::pdf::PREFETCH_COVER_MARGIN as isize)
            .min(config::pdf::PREFETCH_COVER_MARGIN_MAX as isize) as usize
    }

    /// F4/B：**空闲预取走廊**——在 `ensure_window` 静置早退**之前**为走廊 [vis±2] 的空闲页
    /// 派发 0.5 密度整页封面（每帧 ≤ [`PRE_FETCH_COVER_INFLIGHT`]，跨帧预算）。idle 时四个
    /// 在途队列本就空，worker 队列无竞争 → 「空闲期把窗口两侧的底图消化掉」，高速平移
    /// （VeryFast）切入时新页大概率已有可显示底图（WPS「好像全部已加载」的来源）。
    /// worker 只有空闲期消费（`request_render_preview` 出图后 view 收进 `slot.prefetch_cover`），
    /// 优先/几何同封面、但按 Mid 语义不写 raw 缓存（廊封面是瞬态底图，不挤占重着色刷新）。
    ///
    /// 触发前提（调用方 `open::ensure_window` 的 idle 门）全为真：非 fast、四在途队列空、
    /// `window_settled` 且签名一致。本函数只管「选中走廊页 + 跨帧限流 + 回收旧廊封面」。
    pub(crate) fn prefetch_corridor(
        &mut self,
        vis_center: usize,
        _page_width: f32,
        scale_factor: f32,
    ) {
        // ① 先按当前可见中心收回走廊外的旧廊封面（窗口移动 → 距离/预算 LRU）。
        self.evict_prefetch_covers(vis_center);
        // ② 跨帧预算派发：只派「无满封面/无廊封面/无在途、可负担、在走廊内」的页。
        if self.pending_prefetch_cover.len() >= config::pdf::PRE_FETCH_COVER_INFLIGHT {
            return;
        }
        let n = self.dims.len();
        if n == 0 {
            return;
        }
        // L3.2：窗口随速度扩大（`corridor_margin`），滑窗 [vis±M(v)]（idle v≈0 → M=2 基线）。
        let margin = self.corridor_margin();
        let lo = vis_center.saturating_sub(margin);
        let hi = (vis_center + margin).min(n - 1);
        let mut order: Vec<usize> = (lo..=hi).collect();
        order.sort_by_key(|&p| (p as i64 - vis_center as i64).unsigned_abs());
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let mut budget =
            config::pdf::PRE_FETCH_COVER_INFLIGHT.saturating_sub(self.pending_prefetch_cover.len());
        for page in order {
            if budget == 0 {
                break;
            }
            let slot = &self.slots[page];
            // 已有满密度封面/廊封面/任一在途 → 无需再派（不重复派发）。
            if slot.cover.is_some()
                || slot.prefetch_cover.is_some()
                || self.pending_prefetch_cover.contains_key(&page)
                || self.pending_cover.contains_key(&page)
            {
                continue;
            }
            let dim = self.dims[page];
            // **P1 ④（同页去重）**：当前密度 1:1 瓦片已在位（近期可见、预算未逐的残留片）→
            // 该页已有 ≥0.5 密度供给，0.5 preview 是与瓦片双驻留的纯浪费，跳过。
            // 仅「真无底」新页保留 preview（防首帧空白）。旧密度瓦片（缩放中途 tile_scale
            // 不匹配）不拦——它们马上会被惰性作废，preview 仍是该页过渡底图。
            if !slot.tiles.is_empty()
                && (slot.tile_scale
                    - render_scale(self.page_card_display_w(page), scale_factor, dim.0))
                .abs()
                    <= 1e-4
            {
                continue;
            }
            let cscale = cover_scale(dim, self.page_card_display_w(page), scale_factor);
            // 0.5 密度：像素 1/4、~5-12ms/页；可负担才派（病理性页跳过，交给常态路径）。
            let pscale =
                (cscale * config::pdf::PREFETCH_COVER_DENSITY).min(config::pdf::COVER_SCALE_CAP);
            if !cover_affordable(dim, pscale) {
                continue;
            }
            // 走 `request_render_preview`（RenderPreview 消息）：与封面同优先/同几何，但按
            // Mid 语义**不入 raw 缓存、不参与重着色刷新**——廊封面是瞬态低清底图，raw 入缓存
            // 只会挤出可见封面/瓦片原图（切档刷新无消费方，白占 RAW_CACHE_BYTES 预算）。
            let rx = worker.request_render_preview(
                self.doc_id,
                RenderRequest {
                    page,
                    scale: pscale,
                },
                self.nav_gen,    // L2.2 enqueue-n_gen
                self.zoom_epoch, // Z2：发送时打戳当前缩放世代
            );
            self.obs.raster_reqs += 1; // 切档不重栅回归计数
            self.obs.prefetch_reqs += 1; // F4 观测计数（断言 idle 预取确实发生）
            self.pending_prefetch_cover
                .insert(page, (pscale, self.nav_gen, rx));
            budget -= 1;
        }
        // 派发在途后由调用方（idle 分支）`ensure_tile_pump` 启动收图泵。
    }

    /// F4/B：回收在途**走廊封面**（0.5 密度整页）：worker 回传 → 装入 `slot.prefetch_cover`
    /// （`prefetch_cover_scale` 记派发时的 0.5× 密度，render 按当前页宽 CSS 拉伸铺满）。
    /// 若该页此刻已有满密度封面临位/在途（窗口已移到它身上）→ 结果作废直接下线（满封面
    /// 将接管显示，廊封面不与其竞争）。返回是否有新走廊封面入槽（调用方决定重绘）。
    ///
    /// WARN-2（评审接受项）：本类瞬态占位无 recolor 世代守卫——切档前入队的旧色廊封面
    /// 可能短暂落槽闪旧色；瞬态、随后被下一世代满封面/瓦片接管，可接受（不留脏槽）。
    pub(crate) fn collect_prefetch_cover_results(&mut self, scale_factor: f32) -> bool {
        let finished =
            collect_finished(&mut self.pending_prefetch_cover, |(_, _, rx)| rx.try_recv());
        let mut any = false;
        for (page, res) in finished {
            let req_scale = self
                .pending_prefetch_cover
                .remove(&page)
                .map(|(s, _, _)| s)
                .unwrap_or(0.0);
            let Some(res) = res else {
                continue;
            };
            if page >= self.dims.len() {
                continue;
            }
            // 满密度封面**已按当前 cscale 密度入槽** → 走廊结果作废（已锐利，低密 preview
            // 不再需要）。
            // ⚠️ **不再因「封面在途」作废**（A 两段式底图前提）：跳变/常态滚动时满密 cover
            // 渲染 ~30ms（串行），在途期间让 0.5 密度 preview 先入槽作过渡底图（替换「加载中」），
            // cover 到位后 `page_base_image` 自然以 cover 优先、preview 仍留 slot（受 40MB 预算
            // 逐出）——只省下「到达的廉价渲染被白弃」的浪费，不改变任何预算/驻留上限。
            // **S2 修正（评审 BLOCK①）**：仅当「当前 cscale 密度 cover」在位才弃——缩放中途
            // stale cover（`cover_scale ≠ 当前 cscale`，正持旧档的可见页原地连续缩放）在位时
            // preview 应保留入槽，屏显底图从「旧封面 1.12^k 复利拉伸」降为「当前档 0.5 密度」
            // （与 S4 最新档桥同一目标；配合 armed 首帧的 stale cover 迁移 ② 后该场景激活）。
            let cscale = cover_scale(
                self.dims[page],
                self.page_card_display_w(page),
                scale_factor,
            );
            let s = &self.slots[page];
            // **手势期 preview 不换底（第 4 轮同根因的 low-dens 侧）**：`zoom_armed` 期间
            // 已有任何底（cover/prev_cover/prefetch_cover）的页**不**用新档 preview 替换——
            // 屏显底图链 cover→prev_cover 优先，新 preview 到也只会被链挡住/徒增逐档换密
            // churn；仅「全无底」的空页（真正 placeholder）才由新 preview 填一次（拍板：
            // 与 dispatch 侧 `maybe_dispatch_zoom_preview` 的 armed「有底不派」守卫对称）。
            if self.zoom_armed
                && (s.cover.is_some()
                    || s.prev_cover.is_some()
                    || s.prefetch_cover.is_some()
                    // **D2 高倍过渡活基**：`zoom_base` 在供的页已有真密度底，新 preview 到
                    // 只会被链挡住/徒增逐档换密 churn（与 dispatch 侧守卫对称）。
                    || !s.zoom_base.is_empty())
            {
                continue;
            }
            if s.cover.is_some() && (s.cover_scale - cscale).abs() <= 1e-4 {
                continue;
            }
            let Ok(img) = crate::pdf::wrap_render_image(res.bgra, res.width, res.height, res.luma)
            else {
                continue;
            };
            if let Some(s) = self.slots.get_mut(page) {
                if let Some(old) = s.prefetch_cover.replace(img) {
                    self.pending_drops.push(old);
                }
                s.prefetch_cover_scale = req_scale;
                any = true;
            }
        }
        any
    }

    /// L1.2 **VeryFast 落点直达派发**：`jump_armed` 时以 `jump_target`（落点中心）为窗、
    /// 距中心近远排序、≤[`COVER_INFLIGHT`] 满密度封面派发（复用既有 `schedule_covers` 预算，
    /// 不加新预算）——高速带不再纯平移零派发，停靠目标页封面立即在途。落点窗封面全部在槽/
    /// 在途后清零 `jump_armed`（后续由停稳后常态调度接管）；速度离开 VeryFast 时本方法不再被
    /// 调用，`jump_armed` 由调用方清零。
    ///
    /// ⚠️ 落点窗与 `schedule_tiles`/`schedule_fast_covers` 的封面窗同义（`[vis..=vis+dir前骤]`），
    /// **不带** `retire` 桥、也不把回退侧邻居拉进窗：大跳是一次性远距离平移（含 jump 前就在
    /// 窗内、被整体清掉的旧页），没有「方向翻位刚退位」的邻居要桥接——带上 retire 会把
    /// 落在窗缘外侧的孤立页（如向下跳时 `cf-1`）转存成桥，而该页不会被回翻复用 → 残留过渡桥
    /// 破坏 `cover_retire_bridge` 的「下滚稳态零残留」断言（回归实测命中）。
    pub(crate) fn maybe_dispatch_jump_covers(
        &mut self,
        page_width: f32,
        scale_factor: f32,
        scroll_y: f32,
        viewport_h: f32,
    ) {
        if !self.jump_armed {
            return;
        }
        let Some(target) = self.jump_target else {
            self.jump_armed = false;
            return;
        };
        let n = self.dims.len();
        if n == 0 {
            self.jump_armed = false;
            return;
        }
        // 落点窗：分页态按「行界」收窄（T2，`buf_rows=0`：目标行 2 列 ≈ 2 页，行中位半行压
        // 两行时含相邻行 ≤4 页——不缩水下可见页；滚动在途算不出可见行时退化为目标行页区间，
        // 见 `view::paged_jump_cover_window`）。连续模式保持 [target±1] 不变（layout 分支）。
        let (cf, cl) = if self.paged_mode_active() {
            self.paged_layout_cell
                .borrow()
                .as_ref()
                .and_then(|l| {
                    super::super::paged_jump_cover_window(l, self.zoom, target, scroll_y, viewport_h, n)
                })
                .unwrap_or((target.saturating_sub(1), (target + 1).min(n - 1)))
        } else {
            match self.scroll_dir {
                1 => (target.min(n - 1), (target + 1).min(n - 1)),
                -1 => (target.saturating_sub(1), target.min(n - 1)),
                _ => (target.saturating_sub(1), (target + 1).min(n - 1)),
            }
        };
        // A **两段式底图即显**：跳变突发先把落点整窗以 0.5 密度 RenderPreview 底图**一帧铺满**
        // （~1-6ms/张，替换「第 N 页 加载中…」占位）——目标页「有底图」从 ~11 帧（满密 cover
        // 30ms 串行渲染）压到 ~1-2 帧（low-cost preview 先行）；满密 cover→tile 精修交给停稳后
        // 既有常态调度（schedule_tiles），弹跳窗始终有底图桥接、绝不闪空白。
        //
        // ⚠️ **此处特意不派满密 cover**：`collect_prefetch_cover_results` 的守卫对「满密封面
        // 在途页」直接丢弃 preview（防与封面竞争显示）。若同时派 cover+preview，preview 会在
        // cover（30ms）仍排队时被弃 → 双渲全白、底图仍等 cover 30ms。二选一时选 preview：
        // 「更快有底图」是本线目标；精修由停稳调度照常完成。preview 入 `slot.prefetch_cover`
        // （独立槽），不作废/不覆盖任何满密底图，换档期间存续（L3.4 不变式同源守护）。
        //
        // 一次性突发（跳变当帧、非稳态节流），每页至多一次：突破 [`PRE_FETCH_COVER_INFLIGHT`]
        // =2/帧 的常态节流以整窗一帧铺底，但 0.5 密度字节仍由
        // [`PREFETCH_COVER_BUDGET_BYTES`]=40MB 的 evict 全局封顶（旁路照常 `evict_prefetch_covers`
        // 每日回收），不改变任何预算语义。
        self.dispatch_jump_preview_base(cf, cl, page_width, scale_factor);
        // 落点窗 preview 全部在槽/在途 → 清零 jump_armed（后续由停稳常态调度接管精修；
        // 已有满密 cover 也计入「已有底图」）。
        let all_covered = (cf..=cl).all(|p| {
            self.slots[p].cover.is_some()
                || self.slots[p].prefetch_cover.is_some()
                || self.pending_cover.contains_key(&p)
                || self.pending_prefetch_cover.contains_key(&p)
        });
        if all_covered {
            self.jump_armed = false;
            self.jump_target = None;
        }
    }

    /// A 两段式底图（第一段：低成本铺底）：对落点窗 `cf..=cl` 内**尚无任何底图**的页一次性
    /// 派发 0.5 密度 RenderPreview（1.6ms/张量级），一帧内把「加载中」占位替换为可辨识底图。
    /// 与 `prefetch_corridor` 同款请求（不入 raw 缓存、不参与重着色刷新、瞬态低清），只突破
    /// 常态 2/帧 节流（见调用方注释，受 40MB 预算 evict 兜底）。
    fn dispatch_jump_preview_base(
        &mut self,
        cf: usize,
        cl: usize,
        _page_width: f32,
        scale_factor: f32,
    ) {
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let n = self.dims.len();
        for page in cf..=cl.min(n.saturating_sub(1)) {
            if page >= n {
                continue;
            }
            let slot = &self.slots[page];
            // 已有任何底图（满密/廊/缩略/中清）或在途 → 跳过（不重复派发）。
            if slot.cover.is_some()
                || slot.prefetch_cover.is_some()
                || slot.thumb.is_some()
                || slot.mid.is_some()
            {
                continue;
            }
            // **P1 ④（同页去重）**：当前密度 1:1 瓦片在位的页已有 ≥0.5 供给，跳过 preview。
            if !slot.tiles.is_empty()
                && (slot.tile_scale
                    - render_scale(
                        self.page_card_display_w(page),
                        scale_factor,
                        self.dims[page].0,
                    ))
                .abs()
                    <= 1e-4
            {
                continue;
            }
            if self.pending_cover.contains_key(&page)
                || self.pending_prefetch_cover.contains_key(&page)
            {
                continue;
            }
            let dim = self.dims[page];
            let cscale = cover_scale(dim, self.page_card_display_w(page), scale_factor);
            let pscale =
                (cscale * config::pdf::PREFETCH_COVER_DENSITY).min(config::pdf::COVER_SCALE_CAP);
            if !cover_affordable(dim, pscale) {
                continue;
            }
            let rx = worker.request_render_preview(
                self.doc_id,
                RenderRequest {
                    page,
                    scale: pscale,
                },
                self.nav_gen, // L2.2 enqueue-gen（跳变后续世代推进可清 stale，只渲最新落点）
                self.zoom_epoch, // Z2：发送时打戳当前缩放世代
            );
            self.obs.raster_reqs += 1;
            self.obs.prefetch_reqs += 1; // F4 观测计数（跳变铺底也计走廊预取，预算/收敛语义一致）
            self.pending_prefetch_cover
                .insert(page, (pscale, self.nav_gen, rx));
        }
    }

    /// S2 **缩放防抖 preview（已被 armed 满密派发取代，降级为「仅无底冷页」兜底）**：
    /// `zoom_armed` 期间 Idle/Slow/Fast 分支默认改走 `schedule_tiles` 满密派发
    /// （[`config::pdf::ZOOM_FULL_DISPATCH_DEFAULT`]）；本函数只在 **VeryFast+armed**
    /// （高速纯平移零满密）与 env `VUICK_PDF_ZOOM_FULL_DISPATCH=0` 回退态被调用——对可见窗
    /// 按当前 cscale 派 ≤ [`config::pdf::PRE_FETCH_COVER_INFLIGHT`] 枚 0.5 密度 RenderPreview
    /// （复用走廊 `request_render_preview`：不入 raw 缓存、不参与重着色刷新、受 40MB 走廊
    /// 预算 evict 兜底），**每帧至多 2 枚、绝不派满密 cover/tile**。其内部「有底不派」守卫
    /// （cover/prev_cover/prefetch_cover/zoom_base 任一在供即跳过）天然把它限制为「仅全无底
    /// 冷页」的垫底兜底（空页不落「加载中」），与 collect 侧 armed「有底不换」守卫对称。
    ///
    /// 与跳变 preview（`dispatch_jump_preview_base`）的区别：**按当前密度去重**——缩放后
    /// 旧封面由 `relocate_stale_zoomed_covers` 迁入 `prev_cover`（单档桥），显式底图为
    /// 「旧封面单档拉伸」为主（`page_base_image` 优先级 cover→prev_cover→preview），
    /// 本函数派出的当前档 0.5 密度 preview 补位仅对**无封面桥**的页生效，避免复利雾；
    /// 最终档 cover 到位后 `prev_cover.take()` 自动回收桥。跳变 preview 是一次性突发
    /// （每页至多一次），本函数是防抖窗内逐帧渐进预算。
    pub(crate) fn maybe_dispatch_zoom_preview(
        &mut self,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        window: &Window,
    ) {
        if !self.zoom_armed {
            return;
        }
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let (Some(vis_first), Some(vis_last)) =
            self.visible_page_span(start, end, scroll_y, viewport_h, page_width, window)
        else {
            return;
        };
        let n = self.dims.len();
        if n == 0 {
            return;
        }
        let vis_last = vis_last.min(n - 1);
        // 可见页按距中心近远排序（与封面/走廊同款），减去已有在途后的单帧预算。
        let mut budget =
            config::pdf::PRE_FETCH_COVER_INFLIGHT.saturating_sub(self.pending_prefetch_cover.len());
        if budget == 0 {
            return;
        }
        let center = (vis_first + vis_last) / 2;
        let mut order: Vec<usize> = (vis_first..=vis_last).collect();
        order.sort_by_key(|&p| (p as i64 - center as i64).unsigned_abs());
        for page in order {
            if budget == 0 {
                break;
            }
            let slot = &self.slots[page];
            let dim = self.dims[page];
            let cscale = cover_scale(dim, self.page_card_display_w(page), scale_factor);
            let pscale =
                (cscale * config::pdf::PREFETCH_COVER_DENSITY).min(config::pdf::COVER_SCALE_CAP);
            // **手势期 preview 只填不换（dispatch 侧）**：`zoom_armed` 期间已有任何底
            // （cover/prev_cover/prefetch_cover）的页不再派新档 preview——这些页屏显由高密
            // cover/prev_cover（手势前那张）供给，新 preview 到也只会被链挡住/徒增逐档换密
            // churn；仅「全无底」的空页（真正 placeholder）才派一次垫底。与 collect 侧
            // `collect_prefetch_cover_results` 的 armed「有底不换」守卫对称（一面不派、一面
            // 不写，手势期 low-dens 底稳定）。
            if slot.cover.is_some()
                || slot.prev_cover.is_some()
                || slot.prefetch_cover.is_some()
                // **D2 高倍过渡活基**：`zoom_base`（上一档真密度瓦片马赛克）在供的页已是该档
                // 最锐底图（比 0.5 预览高 2× 密度），不派新档 preview（防逐档换密 churn）。
                || !slot.zoom_base.is_empty()
            {
                continue;
            }
            // 当前密度守卫：满密 cover 已是当前档 → 页已锐利无需 preview；当前档 preview
            // 已在槽 / 任一在途 → 不重复派。旧密度 preview（`prefetch_cover_scale≠pscale`）
            // 不拦——缩放中途要按新档重派（顶显示从旧档抬升到当前档）。
            if slot.cover.is_some() && (slot.cover_scale - cscale).abs() <= 1e-4 {
                continue;
            }
            if slot.prefetch_cover.is_some() && (slot.prefetch_cover_scale - pscale).abs() <= 1e-4 {
                continue;
            }
            // **P1 ④（同页去重）**：当前密度 1:1 瓦片已在位 → 已有 ≥0.5 供给，跳过 preview。
            if !slot.tiles.is_empty()
                && (slot.tile_scale
                    - render_scale(self.page_card_display_w(page), scale_factor, dim.0))
                .abs()
                    <= 1e-4
            {
                continue;
            }
            if self.pending_prefetch_cover.contains_key(&page)
                || self.pending_cover.contains_key(&page)
            {
                continue;
            }
            if !cover_affordable(dim, pscale) {
                continue;
            }
            let rx = worker.request_render_preview(
                self.doc_id,
                RenderRequest {
                    page,
                    scale: pscale,
                },
                self.nav_gen, // L2.2 enqueue-n_gen（世代语义不变：防抖收口后下一档若推进可清 stale）
                self.zoom_epoch, // Z2：发送时打戳当前缩放世代
            );
            self.obs.raster_reqs += 1;
            self.obs.prefetch_reqs += 1; // F4 观测计数（缩放 preview 与走廊同计通道，预算/收敛语义一致）
            self.pending_prefetch_cover
                .insert(page, (pscale, self.nav_gen, rx));
            budget -= 1;
        }
    }
}