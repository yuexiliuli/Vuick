//! PDF 阅读器子模块：每帧装配 / 调度驱动（`ensure_window` / `ensure_window_grid`）：
//! 回收在途结果、估速、静态帧门控、按视口调度瓦片 / 网格缩略、淘汰超预算缓存。

use super::*;
use crate::pdf::parser::grid_bucket_width;

impl PdfViewer {
    // ---- 每帧装配 / 调度驱动 ----

    /// 每帧：回收在途结果、估速、刷盘、按视口调度瓦片（常态）/占位（快速拖动）、
    /// 淘汰超预算瓦片。
    pub(super) fn ensure_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 模式切换轻过渡覆盖层泵（B1, 2026-12-01）：挂在 ensure_window **顶部**——阅读 +
        // 网格两分支（网格早退在 `ensure_window_grid` 之后）都经过本处。overlay 活跃期每帧
        // `on_next_frame` 登记续拍帧需求（K222，静止窗也要调度）直到会话摘除（cap / 就绪）。
        self.pump_switch_overlay(window, cx);
        // 每帧刷新窗口缩放密度：`page_width()` 的 1:1 量化用它（必须在下方 refit/调度
        // 消费 page_width 之前写入，保证本帧布局/位图/显示全用同一 sf）。
        self.scale_factor = window.scale_factor();
        if timing_view() {
            eprintln!(
                "[{:.1}ms] [VIEW-TICK] loading={} dims={} pending_t={} pending_c={} fast={} bounds_h={:.0} off_y={:.0}",
                crate::pdf::timing_ms(),
                self.state.loading,
                self.dims.len(),
                self.pending_tiles.len(),
                self.pending_cover.len(),
                self.prev_fast,
                f32::from(self.scroll.bounds().size.height),
                f32::from(-self.scroll.offset().y),
            );
        }
        for arc in std::mem::take(&mut self.pending_drops) {
            cx.drop_image(arc, Some(window));
        }
        // Phase B1：选中弹卡挂起期间任一来源的滚动（滚轮 / 滚动条 / 跳页）都使偏移变化
        // → 关闭卡片，防卡片锚点贴死旧选区位置（与鼠标跟随的重选不同源）。
        if self.sel_card.is_some()
            && self
                .sel_card
                .as_ref()
                .is_some_and(|s| s.scroll != self.scroll.offset())
        {
            self.sel_card = None;
            cx.notify();
        }
        // 非「鼠标缩放」滚动检测（评审 nit）：滚动条拖拽 / 键盘滚动等不经过 `on_scroll_wheel`
        // 的缩放拦截 → 这里每帧比对 offset 快照，变化且**不在缩放防抖窗**（`zoom_armed`，连续
        // Ctrl+滚轮每档都变 offset，但属缩放勿误清）→ 复位水平偏移 + 沟槽兜底锚（回中，防
        // 兜底锚到过期页点）。纯平移/缩放同帧不触发（zoom_armed 为真）。
        let cur = (
            f32::from(self.scroll.offset().x),
            f32::from(self.scroll.offset().y),
        );
        if cur != self.last_ui_scroll {
            self.last_ui_scroll = cur;
            if !self.zoom_armed {
                self.reset_x_zoom();
            }
        }
        // 分页页排（Facing）布局快照：以 zoom=1（fit）口径、**真实阅读视口**算
        // [`PagedLayout`] 并抄入，render 读它做分页定位（显示统一乘 `self.zoom`）。
        // 放在 worker/dims 守卫**之前**：无 worker 的测试夹具/纯态期也保持快照新鲜。
        // 连续阅读（`page_tops`/`compute_layout`）与网格（`GridLayout`）为各自布局，
        // 不建分页快照（渲染按 `page_mode` 走对应分支，读不到残留）。
        // **问题 B**：`paged_layout` 只依赖 (dims, 视口, cols)——滚动不变时结果逐字节相同，
        // 故对 `paged_layout_cell` 快照加 [`PagedFingerprint`] 指纹：仅在指纹变化时重建，
        // 纯滚动/静止帧复用上帧快照（不再每帧分配 5×O(rows) 向量）。
        if !self.grid_mode && self.page_mode != PageMode::Continuous && !self.dims.is_empty() {
            let (pvw, pvh) = self.paged_viewport(window);
            // Single 单页模式已删：分页态只剩 Facing（恒 2 列），死支移除。
            let cols = 2;
            // fit-width（自适应宽度，默认开）：Facing cell_w = cap_w、spread 恰满内容宽；
            // env / 用户偏好关闭 → contain-fit（整页入屏、高度优先，dormant 回退）。
            let fit_width = fit_width_enabled();
            let fp = PagedFingerprint::of(
                self.dims_hash,
                self.dims.len(),
                pvw,
                pvh,
                cols,
                fit_width,
            );
            if self.paged_fingerprint != Some(fp) {
                *self.paged_layout_cell.borrow_mut() = Some(std::sync::Arc::new(paged_layout(
                    &self.dims,
                    pvw,
                    pvh,
                    cols,        // 列数 = 恒 2（Facing 双页）
                    PAGED_GAP_X, // 水平页间距：同行左页↔右页之间（1px）
                    PAGED_GAP_Y, // 垂直行间距：上页↔下页之间（6px）
                    PAGE_PAD_X,  // 四周外白（X/Y 取齐 = PAGE_PAD_X，防分页几何不对称）
                    fit_width,
                )));
                self.paged_fingerprint = Some(fp);
                self.obs.paged_layout_rebuilds += 1;
            }
        } else {
            // 连续/网格/空文档：清掉残留分页快照与指纹（模式切换后渲染走连续/网格分支，
            // 不读它；指纹清空保证再进分页时首帧重建而非误用旧几何）。
            *self.paged_layout_cell.borrow_mut() = None;
            self.paged_fingerprint = None;
        }
        if self.dims.is_empty() || self.worker.is_none() {
            return;
        }
        // ---- 网格模式：独立管线（缩略图调度/收集/行带淘汰），单列 keep_window/schedule/
        // evict/门控 全部跳过——网格用独立 `grid_scroll` 偏移，不干扰单列阅读状态。----
        if self.grid_mode {
            self.ensure_window_grid(window, cx);
            return;
        }
        // **自适应宽度**（fit-width，默认）：连续模式页宽基线 = 内容宽 = 可视宽 − 两侧
        // 页边距（页列铺满内容宽，窗口/侧边栏拉宽拉窄 → 页面随宽度重新适应）。
        // env `VUICK_PDF_FIT_WIDTH=0` / 用户偏好关闭 → 回落 **contain-fit**（整页入屏、
        // 高度优先，dormant 回退路径）：`base_w = min(content_w, view_h·doc_min_ar)`——
        // 与双页（Facing）模式同 fit 口径（Facing 行内 `fit_w = viewport_h·min_ar`），同一
        // 缩放值（状态栏 zoom%）下两模式页视觉大小一致。内容宽 = 可视宽 − 两侧页边距
        // （容器首帧未布局宽为 0 → 回退窗口宽；侧边栏/分屏使可视区窄于窗口时按容器实宽，
        // 页列不相对可视区偏）；视口高读滚动容器真实高（首帧 0 回退窗口高，同
        // [`Self::paged_viewport`] 兜底口径）。窗口/侧边栏拉宽拉窄 → 基线变 → 重排页列布局
        // （页面随窗口缩放），瓦片按新密度由 `schedule_tiles` 惰性重渲；Ctrl+滚轮在基线上
        // 再乘 `zoom`（`adjust_zoom` 重排）。
        let container_w = f32::from(self.scroll.bounds().size.width);
        let view_w = if container_w > 0.0 {
            container_w
        } else {
            window.bounds().size.width.as_f32()
        };
        let container_h = f32::from(self.scroll.bounds().size.height);
        let view_h = if container_h > 0.0 {
            container_h
        } else {
            window.bounds().size.height.as_f32()
        };
        let content_w = (view_w - 2.0 * PAGE_PAD_X).max(1.0);
        let fit_width = fit_width_enabled();
        let new_base = if fit_width {
            content_w
        } else {
            content_w.min(view_h * self.doc_min_ar).max(1.0)
        };
        if (new_base - self.base_w).abs() > 1e-4 {
            // R2 resize 重锚（连续分支）：重算 tops/total 前先取旧 tops、记录当前 scroll、
            // 旧页宽；用纯函数 `zoom_rescroll_anchor`（锚点页 K = 旧布局 first_visible_page）
            // 保持「当前页 + 页内相对比例」，clamp(0, total−view_h)。首次 open 时 sy_old=0 →
            // 结果负/零 → clamp 回 0（start 页顶）；`restore_pending`（阅读进度恢复）在本块后
            // `apply_restore_pending` 覆写（恢复锚优先）；模式切换期 base_w 稳定 → 本分支
            // 不触发（refit 为 no-op，勿破坏）。
            let old_pw = self.page_width();
            let old_tops = std::mem::take(&mut self.page_tops);
            let sy_old = f32::from(-self.scroll.offset().y);
            self.base_w = new_base;
            let pw = self.page_width();
            let (tops, total) = compute_layout(&self.dims, pw);
            if !old_tops.is_empty() && sy_old > 0.0 {
                let ratio = if old_pw > 0.0 { pw / old_pw } else { 1.0 };
                let new_sy =
                    zoom_rescroll_anchor(&self.dims, &old_tops, &tops, old_pw, ratio, sy_old)
                        .clamp(0.0, (total - view_h).max(0.0));
                if (new_sy - sy_old).abs() > 1e-3 {
                    // 保留横向偏移（放大平移态），只重锚纵向。
                    let x_off = self.scroll.offset().x;
                    self.scroll.set_offset(gpui::point(x_off, px(-new_sy)));
                }
            }
            self.page_tops = tops;
            self.total_height = total;
            // K215 判别计数：本次 refit 真走了哪条宽度分支（防 env 门/覆写槽失效假绿）。
            if fit_width {
                FIT_WIDTH_REFIT_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            } else {
                CONTAIN_REFIT_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if timing_view() {
                eprintln!(
                    "[{:.1}ms] [VIEW-REFIT] base_w={:.0} page_width={:.0} view_w={:.0} view_h={:.0} min_ar={:.4} zoom={:.2} fit={fit_width}",
                    crate::pdf::timing_ms(),
                    self.base_w,
                    pw,
                    view_w,
                    view_h,
                    self.doc_min_ar,
                    self.zoom,
                );
            }
            cx.notify();
        }
        // resize 重夹（评审 nit）：视口变化使非溢出偏移上界（居中边距）变 → 超界重夹，保持
        // 渲染/命中「页在视口内」口径（渲染 margin 已 `max(0)` 兜底防负边距，此夹归位坐标）。
        // 布局本帧后容器宽已就位（首帧宽 0 时 `nonoverflow_max_xoff` 回退同口径）；缩放序列内
        // offset 由 `zoom_target_impl` 以同界夹过，此处为 resize 兜底。
        let xoff_bound = self.nonoverflow_max_xoff(self.page_width());
        if self.x_zoom_offset.abs() > xoff_bound {
            self.x_zoom_offset = self.x_zoom_offset.clamp(-xoff_bound, xoff_bound);
        }
        // 阅读进度恢复**待落地滚动**：base_w 已按真实可视宽 refit、`page_tops` 为本帧
        // 布局值——按保存的 `(页, 页内比例)` 逆公式滚回（分母用**显示高**，与 `reading_progress()`
        // 保存侧互逆）。首帧 `scroll.bounds()` 宽为 0 → 容器宽回退窗口宽（base_w 非真实
        // 可视宽）→ 此时**不施加**（保持待落地），下一帧容器宽就位后再按真实布局滚。
        if container_w > 0.0 {
            self.apply_restore_pending();
        }
        let scale_factor = window.scale_factor();
        let page_width = self.page_width();
        let scroll_y = f32::from(-self.scroll.offset().y);

        // 内存水位巡检（仅计时模式）：每 ~30 帧打一行构成，供定位内存大头
        if timing_view() {
            static MEM_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if MEM_TICK
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .is_multiple_of(30)
            {
                self.log_memory_waterline(scale_factor);
            }
        }

        // 1) 回收在途结果——非阻塞；9 个 collect 的 `cx.notify()` **次数/条件**与拆前内联
        //    逐字节一致（见 [`Self::collect_all_results`]）。`collect_any` = 本帧是否有异步
        //    结果落地（slots/pending_drops 变化，预算几何缓存复用失效源之一）。
        let collect_any = self.collect_all_results(cx, scale_factor);

        // 2) 滚动速度估计（EMA，px/帧）+ 迟滞判定 + 滚动方向（F2 封面单向预取用）；
        //    `was_fast` = 上一帧快速态（供三速调度边界世代步进）。
        let was_fast = self.estimate_scroll_speed(scroll_y);

        let viewport_h = f32::from(self.scroll.bounds().size.height);
        // 3) 调度窗：分页走分页几何（`paged_schedule_window`）→ 连续 `keep_window` 回落
        //    （A 线，与旧内联逐字节一致，见 [`Self::schedule_window`]）。
        let (start, end) = self.schedule_window(scroll_y, page_width, viewport_h);

        // 4) 动态瓦片预算 + 钉住集 + R4 均匀降级状态机 + 静态帧门控签名/几何复用判定
        //    （包2 2a 预算几何缓存，见 [`Self::budget_and_degrade`]）。返回 `(sig, idle_sig)`
        //    ——`sig` 供本帧末 `window_sig` 更新、`idle_sig` 供静态帧门控共用。
        let (sig, idle_sig) = self.budget_and_degrade(
            window,
            start,
            end,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            collect_any,
        );

        // 5) 静态帧门控（Sprint 5）：静置且无在途 → idle 分支（走廊预取 + 泵 + 探针）
        //    并**早退**（keep_window/内存封顶/schedule/evict 全跳过）。见
        //    [`Self::try_static_idle_gate`]。
        if self.try_static_idle_gate(
            cx,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            start,
            end,
            idle_sig,
        ) {
            return;
        }

        // `start`/`end` 已在 2.4 处计算（keep_window 同源），此处直接沿用。
        let center = (start + end) / 2;
        // L1.1 大跳检测（每帧 update_fast_flag 后、调度前）：当前可见中心页位移超过
        // JUMP_PAGES_THRESHOLD → 置 jump_armed/jump_target + nav_gen++ 并清掉旧世代在途
        // 条目（预算立即释放）；快速连续跳每帧重算落点、后到覆盖先到。
        // 包2 2a：可见 span 直接取预算阶段刚写入的几何缓存（全量重推 or 复用后同值）——
        // nav_jump 自身零几何（原每帧整窗 `visible_page_span` 也一并归零，2b 顺路收纳）。
        let vis_span = self
            .budget_geom_cache
            .as_ref()
            .map(|c| c.vis_span)
            .unwrap_or((None, None));
        self.update_nav_jump(start, end, vis_span);

        // 4) L0 缩略图内存封顶（保留数超阈值丢离中心最远者，拆除走 `drop_image`）。
        self.cap_thumb_retained(window, cx, center);
        // 5) L0.5 中清内存封顶（数量硬顶，删除统一走 `pending_drops`）。
        self.cap_mid_retained(start, end);

        // 6) 调度（F3 三速分带）……见 [`Self::dispatch_three_speed`]。
        self.dispatch_three_speed(
            window,
            start,
            end,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            was_fast,
        );
        // 6 尾) 回收与 settle（收回廊外旧廊封面 + 瓦片预算淘汰 + 高倍 cover 回收 +
        //        D2 settle 收口清基 + 清尾帧走廊补派，见 [`Self::evict_settle`]）。
        self.evict_settle(window, start, end, scroll_y, viewport_h, page_width, scale_factor);

        // 更新门控状态（本轮已真实跑过调度）：签名对齐当前帧；settled = 非快速态
        // 且调度后无在途瓦片/封面（即确认「已无待派的新 tile 请求」→ 下帧可门）。
        // 快速态（占位调度）或仍有在途 → settled=false，绝不允许静态帧跳过调度。
        self.window_sig = Some(sig);
        self.window_settled =
            !self.prev_fast && self.pending_tiles.is_empty() && self.pending_cover.is_empty();

        // 7) 瓦片在途自刷新：若无用户输入就没有下一次重绘，而瓦片结果要等下一次
        //    `ensure_window` 才收集——启动 ~16ms 泵直到在途瓦片清空（静置也能出图）。
        self.ensure_tile_pump(cx);
    }

    /// 1) 回收在途结果（占位 → 缓存；瓦片 → 拼图；文本/检索 → 各自缓存）——非阻塞。
    /// 包2 2a：`collect_any` 捕获「本帧是否有异步结果落地」（slots/pending_drops 变化），
    /// 是预算几何缓存复用的失效源之一。**硬性约束（包6）**：9 个 `cx.notify()` 的
    /// **次数与条件**与拆前内联逐字节一致（每个 collect 返回真才 notify，纯串行短路无合并）。
    fn collect_all_results(&mut self, cx: &mut Context<Self>, scale_factor: f32) -> bool {
        let mut collect_any = false;
        if self.collect_thumb_results() {
            collect_any = true;
            cx.notify();
        }
        if self.collect_mid_results() {
            collect_any = true;
            cx.notify();
        }
        if self.collect_text_results() {
            collect_any = true;
            cx.notify();
        }
        if self.collect_image_results() {
            collect_any = true;
            cx.notify();
        }
        if self.collect_search_results() {
            collect_any = true;
            cx.notify();
        }
        // 封面（首屏整页锐化）先于瓦片收集：一个 render 即铺满首屏，立即清晰
        if self.collect_cover_results(scale_factor) {
            collect_any = true;
            cx.notify();
        }
        // F4 空闲预取走廊结果收集（0.5 密度整页底图，独立于封面/瓦片密度守卫）。
        if self.collect_prefetch_cover_results(scale_factor) {
            collect_any = true;
            cx.notify();
        }
        if self.collect_tile_results(scale_factor) {
            collect_any = true;
            cx.notify();
        }
        // 重着色刷新结果收集（切档不重栅：worker 对缓存原图现算的新着色副本，替换显示位图）。
        if self.collect_recolor_results(scale_factor) {
            collect_any = true;
            cx.notify();
        }
        collect_any
    }

    /// 2) 滚动速度估计（EMA，px/帧）+ 迟滞判定 + 滚动方向（F2 封面单向预取用）。返回
    /// `was_fast` = **上一帧**快速态（`update_fast_flag` 末尾才覆写为当前态，此处取样作
    /// 批S1 边界世代步进/停滚回账的下降沿判定基准）。
    fn estimate_scroll_speed(&mut self, scroll_y: f32) -> bool {
        let jump = scroll_y - self.last_scroll_y;
        // 方向：>0 向下（页号增大）、<0 向上；delta==0（静止帧）保持上一方向（迟滞，
        // 稳态封面窗口不因「停稳」扩回对称 ±1）。缩放（`adjust_zoom` 同比缩放偏移）只在
        // 交互瞬间给一次伪方向，可见页恒在窗口内，无碍。
        self.scroll_dir = match jump.partial_cmp(&0.0) {
            Some(core::cmp::Ordering::Greater) => 1,
            Some(core::cmp::Ordering::Less) => -1,
            _ => self.scroll_dir,
        };
        let dy = jump.abs();
        self.scroll_velocity = self.scroll_velocity * 0.7 + dy * 0.3;
        // 批S1：落出快速带（Fast/VeryFast → Slow/Idle）的**停滚即回账**检测基线——`prev_fast`
        // 此刻仍是**上一帧**的快速态（`update_fast_flag` 末尾才覆写为当前态），取样作下降沿判定。
        let was_fast = self.prev_fast;
        self.update_fast_flag();
        // L1.3 停稳快进：连续 K=3 帧 |Δy|<2px → 速度直落 Slow（绕过 0.7ⁿ EMA 衰减），
        // 令落点封面立刻可被 Slow/Idle 调度消费（拖拽停稳不再等 150-250ms 的指数衰减）。
        self.update_stop_detection(dy);
        self.last_scroll_y = scroll_y;
        was_fast
    }

    /// 3) 调度窗：分页页拍（Facing）走分页几何（[`Self::paged_schedule_window`]，可见行页
    /// 区间 ±[`config::pdf::PAGED_WINDOW_ROWS`] 行）；非分页 / 无快照回落连续
    /// [`keep_window`]（按连续页高 ±MARGIN 选页）。A 线：分页行高 ≈ 视口 < 连续页高，
    /// 否则可见页会漂出连续窗 → 显示页长驻「加载中」（主因 1/2）。
    fn schedule_window(&self, scroll_y: f32, page_width: f32, viewport_h: f32) -> (usize, usize) {
        self.paged_schedule_window(scroll_y, viewport_h).unwrap_or_else(|| {
            keep_window(
                &self.dims,
                &self.page_tops,
                page_width,
                scroll_y,
                viewport_h,
            )
        })
    }

    /// 2.4) **动态瓦片预算 + 钉住集 + R4 均匀降级状态机**（每帧，含静态帧门控早退帧——
    /// 门控帧也须推进降级计数/保持钉住状态一致，跳过会让「静态 N 帧」解码停在 0）。
    /// 计算本帧预算/pinned（`evict_tiles` 消费）与降级激活（远距离页放不下 → 均匀 0.5 底）；
    /// 返回本帧因降级退休的 cover/清出的瓦片（入 `pending_drops` 下帧 drop_image）。
    ///
    /// 包2 2a：静态度（sig 未变 + 非缩放 + 非快速 + 无异步结果/无待弃）→ 预算阶段几何
    /// **复用上帧缓存**（`budget_geom_cache`，`visible_page_span`+逐页 `page_tile_window`
    /// 重推归零），降级计数/钉住/候选账务照常推进（输出恒等）。失效源列全：scroll/zoom/
    /// viewport/pages/分页特征（`WindowSig` = `idle_sig`）+ wrap 宽/分页态（预算内
    /// `BudgetGeomKey`）+ 异步 collect 落地（`collect_any`）+ 待弃非空（`pending_drops`）
    /// + 快速带（`prev_fast`）+ `zoom_armed`。任一变化 → 走原路径全量重推。
    /// 返回 `(sig, idle_sig)`：`sig` 供本帧末 `window_sig` 更新、`idle_sig` 供静态帧门控
    /// 共用（同一判定）。
    fn budget_and_degrade(
        &mut self,
        window: &mut Window,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        collect_any: bool,
    ) -> (WindowSig, bool) {
        let sig = WindowSig::of(self, scroll_y, page_width, scale_factor, viewport_h);
        let idle_sig = self.window_sig.is_some_and(|s| s == sig);
        let allow_geom_reuse = idle_sig
            && !self.zoom_armed
            && !self.prev_fast
            && !collect_any
            && self.pending_drops.is_empty();
        let degrade_drops = self.update_tile_budget_and_degrade(
            start,
            end,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            allow_geom_reuse,
            window,
        );
        self.pending_drops.extend(degrade_drops);
        (sig, idle_sig)
    }

    /// 2.5) **静态帧门控（Sprint 5）**：滚动/缩放/DPI/视口/页数全未变 + 在途清空 +
    ///      上帧已常态调度确认无待派（`window_settled`）→ 本帧 keep_window/内存封顶/
    ///      schedule/evict 全部跳过。命中返回 `true`（idle 分支已执行走廊预取 + 泵 + 探针），
    ///      调用方**立即早退**。调度是异步投机——跳过只影响后续滚动时冷片延迟，恢复帧立即
    ///      补调；首帧（sig=None）、加载/缩放/尺寸变化帧、任何「在途未决」帧、快速拖动帧都
    ///      绝不门（防贴图迟滞）。跳过帧不采样泵（无在途 + 视口非空 + 非快速 →
    ///      `pump_still_needed` 本就为 false，早退不改变任何泵语义）。
    ///      S3：缩放防抖（zoom_armed）期**必不门**——静态帧早退会跳过 S3 的 idle 计数，
    ///      缩放事件后只剩一帧渲染，`zoom_idle_frames` 到不了 3 帧、防抖永不收口。
    fn try_static_idle_gate(
        &mut self,
        cx: &mut Context<Self>,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        start: usize,
        end: usize,
        idle_sig: bool,
    ) -> bool {
        if idle_sig
            && self.window_settled
            && !self.prev_fast
            && !self.zoom_armed
            && viewport_h > 0.0
            && self.pending_tiles.is_empty()
            && self.pending_cover.is_empty()
            && self.pending_mid.is_empty()
            && self.pending_thumb.is_empty()
            // P3：补查在途——重着色刷新 / 空闲预取走廊封面在途时**不门**，让全量路径
            // 收集结果（防 recolor 晚到结果停在旧着色；走廊在途期间也走全量收口）。
            && self.pending_recolor.is_none()
            && self.pending_prefetch_cover.is_empty()
        {
            if timing_view() {
                eprintln!(
                    "[{:.1}ms] [VIEW-IDLE] 静置帧：跳过 keep_window/schedule/evict",
                    crate::pdf::timing_ms()
                );
            }
            self.obs.idle_gate_skips += 1;
            // F4 空闲预取走廊（WPS「好像全部已加载」的来源）：静置帧早退**之前**为走廊
            // [vis±2] 补 0.5 密度封面——idle 四队列全空（上方已核），把低成本整页底图在
            // 空闲期消化掉；高速平移（VeryFast）切入时新页大概率已有可显示底图。派发在途后
            // 自启一帧收图泵（idle 分支本会早退，不泵则下一帧不会来、走廊结果无人收集）。
            // A 线：走廊中心分页下改走分页可见中心（paged_vis_center），否则竖排页深页走
            // 廊中心错、给「错的页」派邻居封面白耗栅格预算（主因 1 的走廊侧）。
            let vis_first = self
                .paged_vis_center(scroll_y, viewport_h)
                .unwrap_or_else(|| {
                    first_visible_page(&self.dims, &self.page_tops, page_width, scroll_y)
                });
            self.maybe_prefetch_corridor(vis_first, page_width, scale_factor);
            self.ensure_tile_pump(cx);
            // 不更新 `window_sig`/`window_settled`：保持同一静置签名与确认状态。
            // --- 真机取证探针（纯只读，不改调度语义，见 view.rs `diag_enabled`）---
            // 用户真机症状：缩放后在固定比例有时整页雾糊（低密度底图在服务），静止不
            // 清晰、只能靠再次缩放恢复；headless 单 worker 时序与真机有别无法复现。
            // 本探针在「糊住不动」的静态帧门控早退前（可见调度窗：连续 = keep_window ±MARGIN、
            // 分页 = paged_schedule_window 窗）逐可见页打印 LOD 账：各档底图
            // （cover/prev/pref/mid/thumb/tiles）在位情况 + 是否有当前档 cover 在途 + 期望
            // cover 档，供锁定是哪一档低密底图在服务、为何无当前档 cover 补渲。VUICK_DIAG
            // 未设时零开销。（A 线：复用已算 `start/end`，不再重复 keep_window 重算。）
            if diag_enabled() {
                let (dstart, dend) = (start, end);
                if !self.dims.is_empty() && dstart <= dend {
                    for p in dstart..=dend {
                        if let Some(slot) = self.slots.get(p) {
                            let cover = slot
                                .cover
                                .as_ref()
                                .map(|_| format!("{:.2}", slot.cover_scale))
                                .unwrap_or_else(|| "none".to_owned());
                            let prev = if slot.prev_cover.is_some() {
                                "some"
                            } else {
                                "none"
                            };
                            let pref = slot
                                .prefetch_cover
                                .as_ref()
                                .map(|_| format!("{:.2}", slot.prefetch_cover_scale))
                                .unwrap_or_else(|| "none".to_owned());
                            let tiles = if slot.tiles.is_empty() {
                                "0".to_owned()
                            } else {
                                format!("{}@{}", slot.tiles.len(), slot.tile_scale)
                            };
                            let cpend = self.pending_cover.contains_key(&p) as u8;
                            let tpend = self.pending_tiles.keys().any(|(pg, _, _)| *pg == p) as u8;
                            let want = cover_scale(
                                self.dims[p],
                                self.page_card_display_w(p),
                                scale_factor,
                            );
                            let line = format!(
                                "[DIAG-IDLE] p{p} cover={cover} prev={prev} pref={pref} mid={} thumb={} tiles={tiles} cpend={cpend} tpend={tpend} want={want:.2}",
                                slot.mid.is_some() as u8,
                                slot.thumb.is_some() as u8,
                            );
                            eprintln!("{line}");
                        }
                    }
                }
            }
            return true;
        }
        false
    }

    /// 4) L0 缩略图内存封顶：保留数超 [`THUMB_CACHE_PAGES`] 时丢离视口中心最远的，
    ///    拆除走 `drop_image`（显式下线 GPU 纹理工卡，否则仅丢 Arc 会累积显存提交）。
    fn cap_thumb_retained(&mut self, window: &mut Window, cx: &mut Context<Self>, center: usize) {
        let thumb_retained = self.slots.iter().filter(|s| s.thumb.is_some()).count();
        if thumb_retained > THUMB_CACHE_PAGES {
            let mut th_candidates: Vec<(usize, u64)> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.thumb.is_some())
                .map(|(i, _)| (i, (i as i64 - center as i64).unsigned_abs()))
                .collect();
            th_candidates.sort_by_key(|&(i, d)| (d, i));
            let excess = thumb_retained - THUMB_CACHE_PAGES;
            let mut dropped: Vec<Arc<RenderImage>> = Vec::new();
            for (i, _) in th_candidates.into_iter().take(excess) {
                if let Some(slot) = self.slots.get_mut(i)
                    && let Some(arc) = slot.thumb.take()
                {
                    dropped.push(arc);
                }
            }
            for arc in dropped {
                cx.drop_image(arc, Some(window));
            }
        }
    }

    /// 5) L0.5 中清内存封顶：中清页（~1.5MB/张）数量硬顶。删除统一走 `pending_drops`
    ///    （下一帧开头 `cx.drop_image` 显式下线 GPU 纹理，防显存/提交内存缓慢累积）。
    fn cap_mid_retained(&mut self, start: usize, end: usize) {
        let mid_retained = self.slots.iter().filter(|s| s.mid.is_some()).count();
        if mid_retained > MID_CACHE_PAGES {
            // LRU 先与槽同步（删除即丢引用，保证预算与队列一致），再按 LRU 淘汰。
            self.mid_lru
                .retain(|&p| self.slots.get(p).is_some_and(|s| s.mid.is_some()));
            let excess = mid_retained - MID_CACHE_PAGES;
            let mut evicted = 0usize;
            let mut dropped: Vec<Arc<RenderImage>> = Vec::new();
            // P3：淘汰页先收集到 evicted_set，循环外单次 retain 删除——替代原每页一次
            // `mid_lru.retain(|&p| p != idx)` 的 O(n) → 整体 O(n²)（且 427 已同步 retain 一次）。
            let mut evicted_set: HashSet<usize> = HashSet::new();
            // 第一遍：只淘汰可见窗之外的**最久未用**页（回翻场景保最近看过的）；
            // 第二遍：窗口内兜底（全部可见时仍能压回预算）。
            for pass in 0..2 {
                if evicted >= excess {
                    break;
                }
                let idxs: Vec<usize> = self
                    .mid_lru
                    .iter()
                    .copied()
                    .filter(|&p| pass == 1 || p < start || p > end)
                    .collect();
                for idx in idxs {
                    if evicted >= excess {
                        break;
                    }
                    let Some(slot) = self.slots.get_mut(idx) else {
                        continue;
                    };
                    if let Some(arc) = slot.mid.take() {
                        evicted_set.insert(idx);
                        dropped.push(arc);
                        evicted += 1;
                    }
                }
            }
            // 单次 retain 移除全部已淘汰页（替代循环内逐页 retain 的 O(n²)）。
            if !evicted_set.is_empty() {
                self.mid_lru.retain(|&p| !evicted_set.contains(&p));
            }
            self.pending_drops.extend(dropped);
        }
    }

    /// 6) 调度（F3 三速分带）：常态（Idle/Slow）→ 瓦片+封面（瓦片先派防封面堵小片）；
    ///    中速带（Fast）→ 满密度封面优先、封面不可负担页回退中清/缩略占位；
    ///    高速带（VeryFast）→ 纯平移不派新栅格（含占位，渲染队列不加活），新进页由 F4
    ///    预取走廊兜底。之后统一做瓦片字节预算淘汰。
    ///    内含（保序，与旧内联逐字节一致）：L1.2 落点直达使命结束清零 → S3 缩放防抖收口
    ///    （zoom_armed 推进 reloc/drop_stale/harvest + debounce 到期收口）→ 批S1 快速带
    ///    边界世代步进（`was_fast` 为上游保存的上一帧快速态）→ 三速 match 派发。
    fn dispatch_three_speed(
        &mut self,
        window: &mut Window,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        was_fast: bool,
    ) {
        // L1.2：速度离开 VeryFast → 落点直达使命结束（后续由停稳/常态调度接管），清零
        // `jump_armed`/`jump_target`——防止旧落点标记在下次高速带残留派发旧窗封面。
        if self.speed_state != SpeedState::VeryFast {
            self.jump_armed = false;
            self.jump_target = None;
        }
        // S3 缩放防抖收口：`zoom_armed` 期间每帧自增 idle 计数；连续
        // [`config::pdf::ZOOM_DEBOUNCE_FRAMES`] 帧无新缩放事件 → 清 `zoom_armed` 并强制
        // Slow（绕过 EMA 衰减），让下方 Idle/Slow 分支的常态调度 `schedule_tiles` 按
        // **最终 cscale** 一次性满密 cover+tile 收口（在途旧档由既有 scale 守卫自动弃，
        // 无需 cancelRendering）。`adjust_zoom` 每档都重置 `zoom_idle_frames=0`，缩放中
        // 档间间隙不误收口。
        if self.zoom_armed {
            // S2/S4 前置（评审 BLOCK②）：armed 推进首帧把可见窗内 stale cover 迁入
            // prev_cover（cover=None）作单档桥——缩放档间旧密度位图转存为平滑底（GPU 拉伸），
            // 新合同下 armed 仍每档按当前 cscale 满密重派（下方 Idle/Slow/Fast 默认走
            // `schedule_tiles`），新旧之间由 collect 入槽/S4 桥衔接（见 collect.rs）。
            let reloc = self.relocate_stale_zoomed_covers(start, end, page_width, scale_factor);
            self.pending_drops.extend(reloc);
            // Z2 收口前置：释放缩放中间档的在途预算（cover/tile/preview 旧档条目直接移除），
            // 让预算立刻让给「当前 cscale」的新满密派发。
            self.drop_stale_scale_pending(page_width, scale_factor);
            // D2 高倍过渡活基收割（Folio 对齐核心）：armed 首帧把高倍可见页的**上一档真密度
            // 瓦片**挪进 `zoom_base` 作屏显底（马赛克，比 cap 4.0 糊封面拉伸更锐 → 消除「先糊
            // →整组原子换」的「先糊」段）。在 `evict_tiles` **之前**调用：挪空后同帧 evict 不再
            // 误逐它们（它们是屏显底、非可逐出缓存）。幂等：首帧挪空后 `zoom_base_scale>0` 直接
            // 跳过；低倍/首屏不收割 → zoom_base 恒空、零开销。
            self.harvest_zoom_base(start, end, scale_factor, page_width);
            self.zoom_idle_frames += 1;
            if self.zoom_idle_frames >= config::pdf::ZOOM_DEBOUNCE_FRAMES {
                self.zoom_armed = false;
                self.speed_state = SpeedState::Slow;
                self.prev_fast = false;
                // #5 去 E（高倍收口雾窗）：收口当帧对 cur>4 纯瓦片页把 TILE_INFLIGHT 临时
                // 抬到 SETTLE_TILE_BURST_MAX 一次性出清可见瓦片（schedule_tiles 消费后自清）。
                self.settle_tile_burst = true;
            }
        }
        // 批S1 **快速带边界世代步进**（`was_fast` 采样于本帧 `update_fast_flag` 前 = 上一帧快速态）：
        // 进入与落出快速带各步进一次 `nav_gen`——不是逐 horizon 步进（实测那会让每步回补
        // 整个当前窗在途 → disp 24→224 churn），只在两个边界做「dequeue 兜底」：
        // ① 上升沿（`!was_fast && is_fast()`，拖拽起手）：清掉**预拖尘封**的在途——开文档/停稳时
        //    idle 走廊派发的 0.5 密度 preview（页 1..40 量级）还堆在 worker FIFO 里，起手就拖会让
        //    它们先渲完（纯浪费）再轮到当前可见页。起手即步进 → worker 出队把它们世代 drop。
        // ② 下降沿（`was_fast && !is_fast()`，**停滚即回账**）：持续快速拖期间已派发的封面/瓦片/
        //    占位可能压在 worker FIFO 里等渲（世代未步进时已滚走页封面不会自己消失）——停滚转常态
        //    调度的当帧步进，清掉旧世代在途，下文 `schedule_tiles` 以新世代立即重派当前可见页封面
        //    → worker 队列不再有已滚走页积压，可见页封面直达（settle 从“等 ~10 张滚走页封面清账
        //    ~350ms”压到“只等当前可见 1-2 张”）。
        if was_fast != self.speed_state.is_fast() {
            self.step_nav_gen();
        }
        match self.speed_state {
            SpeedState::Idle | SpeedState::Slow => {
                if self.zoom_armed && !config::pdf::zoom_full_dispatch_enabled() {
                    // [VUICK_PDF_ZOOM_FULL_DISPATCH=0] 回落 preview-only 旧行为（运行时 A/B
                    // 与回退）：armed 期只派 ≤PRE_FETCH_COVER_INFLIGHT 枚 0.5 密度 preview 顶
                    // 显示，防抖到期由上方清 `zoom_armed` 后再落本分支的 `schedule_tiles` 满密收口。
                    self.maybe_dispatch_zoom_preview(
                        start,
                        end,
                        scroll_y,
                        viewport_h,
                        page_width,
                        scale_factor,
                        window,
                    );
                } else {
                    // 默认（Folio 同款）：armed 期也按**当前 cscale** 满密派发（走既有
                    // schedule.rs 可见窗/预算/世代 stamp）——缩放全程重栅、屏显每档贴近目标密度；
                    // VeryFast+armed 才保留 preview（高速纯平移零满密）。防抖收口语义不变。
                    self.schedule_tiles(window, start, end, page_width, scale_factor, scroll_y);
                }
            }
            SpeedState::Fast => {
                if self.zoom_armed && !config::pdf::zoom_full_dispatch_enabled() {
                    self.maybe_dispatch_zoom_preview(
                        start,
                        end,
                        scroll_y,
                        viewport_h,
                        page_width,
                        scale_factor,
                        window,
                    );
                } else {
                    // armed+中速拖拽复合：默认满密派发（与 Idle/Slow 同一 schedule_tiles）；
                    // 非 armed 仍走 `schedule_fast_covers`（既有 F3 中速带封面优先语义）。
                    if self.zoom_armed {
                        self.schedule_tiles(window, start, end, page_width, scale_factor, scroll_y);
                    } else {
                        self.schedule_fast_covers(
                            window,
                            start,
                            end,
                            scroll_y,
                            viewport_h,
                            page_width,
                            scale_factor,
                        );
                    }
                }
            }
            SpeedState::VeryFast => {
                // 极快平移主路径：不派可见页新栅格（封面/瓦片/占位一律不加活）——已缓存
                // 封面/瓦片原位即锐；新进视口未缓存页由 F4 预取走廊兜底（L3.1 起走廊在
                // 四主队列空时仍补 0.5 密度封面，≤2/帧、40MB 预算封顶），个别无隙页短暂
                // 「加载中」、降速即恢复，属可接受取舍。
                // **L1+L2 大跳落点直达**：`jump_armed` 为真时不再纯平移零派发——转对落点页
                // （`update_nav_jump` 刚武装的 `jump_target`）满密度派发封面（≤COVER_INFLIGHT
                // 复用既有预算；nav_gen 世代保证快速连续跳只渲染最新落点，旧请求出队即被
                // worker drop、在途旧结果被 view 清 pending 丢弃）。落点窗全部在槽/在途后
                // `maybe_dispatch_jump_covers` 自行清零；停稳后由 L1.3 直落 Slow 常态接管。
                // **S2 缩放 + 高速拖拽复合**：`zoom_armed` 为真（且非大跳）时，VeryFast 纯
                // 平移原本零派发——缩放期 visible 窗仍按当前 cscale 派 preview 顶住，防抖
                // 到期收口由常态调度接管；滚动大跳仍走 `jump_armed` 优先。
                if self.jump_armed {
                    self.maybe_dispatch_jump_covers(page_width, scale_factor, scroll_y, viewport_h);
                } else if self.zoom_armed {
                    self.maybe_dispatch_zoom_preview(
                        start,
                        end,
                        scroll_y,
                        viewport_h,
                        page_width,
                        scale_factor,
                        window,
                    );
                }
            }
        }
    }

    /// 非 idle 帧（窗口有移动/调度运行）的回收与 settle，保序（与旧内联逐字节一致）：
    /// 收回廊外旧廊封面（距离 LRU + 字节预算）→ 瓦片字节预算淘汰 → S5 高倍 cover 回收
    /// （按可见矩形对账）→ D2 settle 收口清基（新全密整组到位清 `zoom_base`）→ 清尾帧
    /// 走廊补派。中心页分页下走分页可见中心（与 idle 分支同口径），防深页「给错的页」派廊封面。
    fn evict_settle(
        &mut self,
        window: &mut Window,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
    ) {
        // F4/B：非 idle 帧（窗口有移动/调度运行）按当前可见中心收回走廊窗外的旧廊封面
        // （距离 LRU + 字节预算）。idle 静置期的挂在 idle 分支的 `maybe_prefetch_corridor` 内。
        // A 线：中心页分页下走分页可见中心（与 idle 分支同口径），防深页「给错的页」派廊封面。
        let vis_first = self
            .paged_vis_center(scroll_y, viewport_h)
            .unwrap_or_else(|| {
                first_visible_page(&self.dims, &self.page_tops, page_width, scroll_y)
            });
        self.evict_prefetch_covers(vis_first);
        self.evict_tiles(start, end, scale_factor);
        // S5 高倍 cover 回收（高倍稳态 1:1 瓦片接管后，cap 截断的 4.0 密度 cover 只是
        // 32MB/页 双驻留 + 边隙透雾的旧密度整页图 → 回收；评审 BLOCK③ 后按可见矩形对账，
        // 未铺满可见区不回收）。
        self.retire_high_scale_covers(
            start,
            end,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            window,
        );
        // D2 settle 收口清基：新全密瓦片对可见带**整组到位** → 清该页 `zoom_base`（Arc 入
        // pending_drops 下线），屏显原子切到新全密（马赛克不再显示）。armed 期无新瓦片 → 天然
        // 不清（屏显仍由 zoom_base 供底）；低倍页恒空直接跳过。
        self.clear_zoom_bases_when_group_complete(
            start,
            end,
            scroll_y,
            viewport_h,
            page_width,
            scale_factor,
            window,
        );
        // F4/B：清尾帧（非快速 + 四主队列全空）也尝试派发走廊——「最后一帧工作清空后泵
        // 须续出几帧把走廊填掉」，否则没有任何 idle 帧会到来（泵在清尾帧即停）。
        self.maybe_prefetch_corridor(vis_first, page_width, scale_factor);
    }

    /// `(page, frac)` 阅读进度恢复的**目标滚动 sy**（包4 4a **单源**，K153）：
    /// Facing/连续两分支公式逐字节保持原值，收敛为唯一实现——`apply_restore_pending`
    /// 与 `switch.rs::restore_target_scroll_y`（A3 白帧守卫投影）的**两处旧内联**各一行
    /// 调用本函数（原 switch.rs 注释自曝「与 ensure.rs 逐式一致——须同步两处」的漂移
    /// 战场，2026-12-02 重影/对不齐根因）。paged 分支 `r = page_row_of(k)`、`sy =
    /// frac_to_offset(row_top, cell_h[k], frac, zoom)`（行顶 + frac·该页自身高 ×zoom，
    /// 与 reading_progress 保存侧互逆，`paged_max_scroll` 夹）；连续分支
    /// `sy = top[k] + frac·disp_h[k]`（`total_height` 夹）。
    pub(crate) fn restore_scroll_y(&self, page: usize, frac: f32) -> f32 {
        let k = page.min(self.dims.len().saturating_sub(1));
        if self.paged_mode_active()
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
            && layout.cols > 0
        {
            let zoom = self.zoom.max(0.01);
            let r = crate::pdf::layout::page_row_of(layout, k);
            let row_top = layout.row_top[r];
            let cell_h = layout
                .cell_h
                .get(k)
                .copied()
                .unwrap_or_else(|| layout.row_height(r));
            crate::pdf::layout::frac_to_offset(row_top, cell_h, frac.clamp(0.0, 1.0), zoom)
                .clamp(0.0, self.paged_max_scroll())
        } else {
            let disp_h = display_height(self.dims[k], self.page_width()).max(1.0);
            let top = self.page_tops.get(k).copied().unwrap_or(0.0);
            (top + frac.clamp(0.0, 1.0) * disp_h).min(self.total_height.max(0.0))
        }
    }

    /// 应用「阅读进度恢复待落地滚动」`restore_pending`（若有）：分页/连续两分支与原 ensure
    /// 内联逻辑逐字一致，抽离供 open 恢复与模式重锚（`set_page_mode` 的页对应重锚共用同一份）
    /// 常规路径（refit 后）使用——避免两处拷贝分叉（K32）。
    fn apply_restore_pending(&mut self) {
        let Some((page, frac)) = self.restore_pending.take() else {
            return;
        };
        let k = page.min(self.dims.len().saturating_sub(1));
        // 分页分支：`(page, frac)` → 行 `r = page/cols`、显示口径 `sy = 行顶×zoom +
        // frac·**该页自身高 cell_h[page]**×zoom`（与 `reading_progress()` 分页保存侧互逆，
        // 页内 frac 同分母）；并把 sticky 列钉到 `page % cols`——连续→Facing 时连续侧
        // `page` 已含「读者实际在读的页（含右/奇页）」，其列即 sticky 记忆，此后再切回
        // 连续按同列解析零漂移。受 `paged_max_scroll` 夹。
        // 换算 = `restore_scroll_y`（包4 4a 单源，与 switch 投影共用；下面只保留副作用）。
        let paged_applied = self.paged_mode_active()
            && self.paged_layout_cell.borrow().as_ref().is_some_and(|l| l.cols > 0);
        if paged_applied
            && let Some(layout) = self.paged_layout_cell.borrow().as_ref()
        {
            self.facing_anchor_col = k % layout.cols;
        }
        let sy = self.restore_scroll_y(page, frac);
        self.scroll.set_offset(gpui::point(px(0.), px(-sy)));
        if paged_applied {
            self.last_scroll_y = sy;
        }
    }

    /// 网格模式的每帧管线（`ensure_window` 的 `grid_mode` 分支）：**滚动风暴检测（首行）→
    /// 网格缩略图在途收集 → 可视化带派发（低清/全清双档，限各档每帧预算）→ 行带外回收**。
    /// 静态帧门控 / keep_window / 瓦片调度概不参与——网格自带独立滚动偏移与独立缩略图槽。
    pub(super) fn ensure_window_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 本线 A：进入网格「以当前阅读页为焦点」消费点——放在 resolve / prewarm / schedule
        // **之前**（偏移必须先于一切按 offset 的几何/调度落地，同一帧生效）。网格滚动容器
        // 布局就绪（`grid_scroll.bounds().h > 0`）才可算几何；pending 未消费的那一帧跳过
        // 下方 prewarm / schedule（防按旧 offset 派发顶部带浪费，`skip_entry_band`）。消费后
        // 清 pending，下一帧按新几何正常调度。以页 0 进 → off≈0（与既有归零行为逐位一致）。
        let skip_entry_band = self.grid_pending_entry_page.is_some();
        if skip_entry_band && self.grid_scroll.bounds().size.height.as_f32() > 0.0 {
            let off = self.grid_entry_scroll_off(window).unwrap_or(0.0);
            self.grid_scroll.set_offset(gpui::point(px(0.), px(-off)));
            self.grid_pending_entry_page = None;
            // 消费后几何已变：旧 key 顶部带作废 → 下方以新几何重推带宽预熟。
            self.grid_prewarm_pushed = None;
        }
        // B7（Path-K, 2026-12-02）：网格滚动条拖拽 / 键盘 / 程序化滚动 = **交互即取消**滑动
        // 过渡覆盖层（Folio 对齐；滚轮路径已由 `on_scroll_wheel` 取消，本处兜滚动条拖拽等
        // 不经滚轮监听的滚动源）。**跳过入口消费帧**（`grid_pending_entry_page` 消费落
        // offset 的帧）——翻转本身正在落位，防入场过渡被自身滚动画偏移误杀；快照每帧刷新
        // （含 entry 帧），次帧无变化不误触发。
        let grid_off_y = f32::from(self.grid_scroll.offset().y);
        if !skip_entry_band && grid_off_y != self.obs.grid_scroll_snapshot_y {
            self.cancel_switch_overlay();
        }
        self.obs.grid_scroll_snapshot_y = grid_off_y;
        // 滚动风暴检测（首行）：相邻帧滚动偏移差 ≥ GRID_STORM_CHANGE_PX → 风暴态（快滚期
        // 低清派发 + 占位弱化）；连续 GRID_STORM_IDLE_FRAMES 帧几乎静止 → 退出（idle 升级
        // 接管）。风暴标志本帧即被 schedule_grid_thumbs / build_grid_cards 同帧读取。
        let off = f32::from(-self.grid_scroll.offset().y);
        if (off - self.obs.grid_last_offset).abs() >= GRID_STORM_CHANGE_PX {
            self.grid_storm = true;
            self.grid_storm_idle_frames = 0;
        } else {
            self.grid_storm_idle_frames += 1;
            if self.grid_storm_idle_frames >= GRID_STORM_IDLE_FRAMES {
                self.grid_storm = false;
            }
        }
        // 滚动方向（本批「方向感知预取」）：偏移显著增大 = 向下滚（dir=+1，超前补下方大行号
        // 页）、显著减小 = 向上滚（dir=−1）；静止微移保持上一方向（防抖动翻转）。
        let delta = off - self.obs.grid_last_offset;
        if delta >= GRID_STORM_CHANGE_PX {
            self.grid_scroll_dir = 1;
        } else if delta <= -GRID_STORM_CHANGE_PX {
            self.grid_scroll_dir = -1;
        }
        self.obs.grid_last_offset = off;
        // 带宽预熟**滚动重定中心推送（节流）**（本线）：每帧按当前视口计算 `(中心页, 近/中带
        // 区间, 全清桶)`，与上次推送比较——只有**跨行/跨桶**（几何真正变化）才 `set_grid_prewarm`
        // 重新定心（同一窗口内静止/微移幂等跳过）。滚动把中心重定 → worker 从新中心重扫
        // 近/中带（旧窗口已缓存页快速跳过、只渲新入带页）；风暴期不逐帧重启（成本只限新入
        // 带页，且 gate 后的 5.5 步本就在 view 派发排空后跑）。`push_grid_prewarm` 内部按
        // `grid_prewarm_pushed` 比较节流，故每帧调用零赘余。
        // P3：几何一次算两处用——push 与下方风暴中心共用同一 `grid_prewarm_geom`，省一次
        // grid_layout 分配。内联 push_grid_prewarm 的推送体（逻辑与 grid.rs 逐字一致，仅复用
        // 已算 geom；grid.rs 版供 set_grid_mode/set_grid_zoom 的 None 路径继续用）。
        let prewarm_geom = if skip_entry_band {
            None // 本线 A：pending 未消费帧跳过带宽预熟（顶部带浪费派发）。
        } else {
            self.grid_prewarm_geom(Some(window))
        };
        if let Some(geom) = prewarm_geom {
            if let Some(worker) = self.worker.clone() {
                let scale = self.scale_factor.max(1.0);
                let full_card = self.grid_card_width();
                let quick_card = grid_quick_target_px(full_card * scale) / scale;
                let key = (
                    geom.center_page,
                    geom.window,
                    geom.near,
                    grid_bucket_width(full_card),
                    geom.storm,
                );
                if self.grid_prewarm_pushed != Some(key) {
                    worker.set_grid_prewarm(
                        self.doc_id,
                        full_card,
                        quick_card,
                        self.scale_factor,
                        geom,
                    );
                    self.grid_prewarm_pushed = Some(key);
                }
            }
        }
        // 批S2 **风暴期网格窗口调度**（2026-12-01 规格反转，取代旧「逐帧世代步进」）：风暴中
        // 每帧计算当前可视带中心页，与上次步进时不同（滚动把中心推向新行/新页）→ **改推
        // 区间化风暴窗** [`grid_storm_window_range`]（worker 出队 Grid 只 drop「页出窗」的滚走
        // 旧带请求，窗内照常渲；旧逐帧 `grid_step_gen` 世代杀在途是「网格滚动加载空白」滚期
        // 0 落地根因）。**入口/出口各一次** `grid_step_gen`：入口清 idle 期「已有图页」升级在途、
        // 出口清风暴积压让位 idle 升级；风暴期中心变化不再逐帧步进（窗口负责 worker 侧
        // never-start，探针 `pdf_scroll_storm_waste` GRID 场景基线 started≈152、落底带
        // consumed 0/22 整结算窗不可达 → 修复后落底带及时供给）。
        if self.grid_storm {
            let center = prewarm_geom.map(|g| g.center_page);
            if center.is_some() && center != self.grid_storm_last_center {
                // 2026-12-01 修复：风暴期**不再逐帧 `grid_step_gen` 世代杀在途**（滚期 0 落地的
                // 根因——每帧中心变即步进，worker 出队 `n_gen < mirror` 逐帧 drop 全部网格请求）。
                // 改推**区间化风暴窗**（可视 ±[`GRID_ROW_BUFFER`] + 方向 [`GRID_STORM_AHEAD_ROWS`]
                // 行，与派发带同源 [`grid_storm_window_range`]）：worker 出队 Grid 只 drop「页出窗」
                // 的滚走旧带请求，窗内新带请求照常渲染落地 → 风暴滚动中缓存有图的欠密 QUICK
                // 持续上屏（显示侧「凡有图即上屏」（B2a），两测均翻绿）。
                // 风暴**入口**（`grid_storm_last_center` 由前 idle 帧置 None）：一次
                // `grid_step_gen` 清 idle 期在途（风暴前遗留的「已有图页」全清升级请求属陈旧持有
                // ——风暴只派无图页 QUICK；入口清积压恢复「风暴清 stale 在途」语义，不逐帧杀 →
                // 滚期新带仍能落地，grid_scroll_small_round_trip 回看零重载契约不违约）。后续
                // 同风暴帧 last_center 已置 Some → 不再步进（窗口负责 worker 侧 never-start）。
                if self.grid_storm_last_center.is_none() {
                    self.grid_step_gen();
                }
                if let Some(w) = self.worker.clone() {
                    let vh = self.grid_viewport(window).1;
                    let layout = self.grid_layout_cached(Some(window));
                    let off = f32::from(-self.grid_scroll.offset().y);
                    let win = grid_storm_window_range(
                        &layout,
                        off,
                        vh,
                        self.grid_scroll_dir,
                        self.dims.len(),
                    );
                    // 评审 REQUEST-CHANGES（2026-12-01）：**镜像 worker 窗外 drop**——worker 丢单
                    // 不通知 view → view `pending_grid` 窗外条目滞留成幽灵，回看/方向反转回滚到
                    // 这些页时 schedule 误判「在途」不再重派 → 白屏直至风暴退出（破坏 keep-window
                    // 内回看零重载契约）。推窗**同一时刻**同步剔窗外在途（同窗同公式 → 与 worker
                    // drop 逐条一致：被丢页回到「未派发」态，风暴期回看即重新可派）。
                    if let Some((ws, we)) = win {
                        self.pending_grid.retain(|&p, _| p >= ws && p <= we);
                    }
                    w.set_grid_storm_window(self.doc_id, win);
                }
                self.grid_storm_last_center = center;
            } else if center.is_none() {
                self.grid_storm_last_center = None;
            }
        } else if self.grid_storm_last_center.is_some() {
            // 停滚边界：解除风暴窗（None = 全放行，idle 升级不受限）+ **一次** `grid_step_gen`
            // 杀风暴积压（落底带 QUICK 已在 `grid_thumbs` 保活；在途旧请求扔掉让位 idle 新派发，
            // 防 FIFO 陈旧请求延迟结算窗）——旧实现逐帧步进只在风暴态；此处保留风暴出口一次。
            self.grid_storm_last_center = None;
            if let Some(w) = self.worker.clone() {
                w.set_grid_storm_window(self.doc_id, None);
            }
            self.grid_step_gen();
        }
        // 泵保真：风暴期低清请求排空后渲染不再变化、无事件触发下一次重绘 → 强制 notify
        // 保泵，防「低清排空后缺帧升级全清」的停滞（对齐瓦片自刷新泵的静态帧驱动姿势）。
        if self.grid_storm {
            cx.notify();
        }
        // S2 旋转动画（本线）：旋转 reload 后的待启动标记 → 本帧（窗口在手）落地动画源；
        // 动画在途 → 推进帧 + 强制 notify（防静止停帧）；全部 applied 后停 notify（静态
        // 等新栅格替换，避免永久 60fps 空泵）。
        if let Some((pages, quarter)) = self.grid_rotate_pending.take() {
            self.prepare_grid_rotate(&pages, quarter, window, cx);
        }
        if self.grid_rotate_anim.is_some() {
            self.pump_grid_rotate_anim(cx);
            if self
                .grid_rotate_anim
                .as_ref()
                .is_some_and(|a| a.targets.iter().any(|t| !t.applied))
            {
                cx.notify();
            }
        }
        if self.collect_grid_results() {
            cx.notify();
        }
        // 本线 A：pending 未消费帧跳过可视化带派发（顶部带浪费派发），消费后下一帧正常。
        if !skip_entry_band {
            self.schedule_grid_thumbs(window);
        }
        self.evict_grid_thumbs(window);
        self.ensure_tile_pump(cx);
    }

    // ---- S2 网格旋转动画（本线）：启动（prepare）+ 每帧泵（pump） ----

    /// S2 旋转动画**启动**（`grid_rotate_pending` 消费）：对每个被转页——**且**在当前网格
    /// 可视带内（`grid_visible_range`）——**且** `grid_thumbs` 有旧条目（有旧图可作动画源）
    /// → 取旧图字节、就地面积平均降采样 ≤96px（[`GRID_ROT_MAX_SRC_W`]）存 `GridRotateSrc`。
    /// 无旧图（走 S1 占位从一开始）或带外（滚入时新栅格已接管）页不进入动画。
    /// 全部筛选后仍有目标才挂 `grid_rotate_anim`（`started = now`，fake 时钟可控）；空 →
    /// 本次旋转无可动画目标（占位/新图路径），不挂。只在本帧（窗口在手）调用一次。
    /// `pub(super)`：`view::tests` 合成状态机测试直接驱动（`ensure_window_grid` 被
    /// worker 守卫——合成 viewer 无 worker 不经过管线，见 T5b 测试注释）。
    pub(super) fn prepare_grid_rotate(
        &mut self,
        pages: &[usize],
        quarter: i32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.dims.is_empty() {
            return;
        }
        let vh = self.grid_viewport(window).1;
        let layout = self.grid_layout_cached(Some(window));
        let offset = f32::from(-self.grid_scroll.offset().y);
        let Some((start, end)) = grid_visible_range(&layout, offset, vh) else {
            return;
        };
        let mut targets = Vec::new();
        for &p in pages {
            if p < start || p > end {
                continue;
            }
            let Some(t) = self.grid_thumbs.get(&p) else {
                continue; // 无旧图 → S1 占位从一开始，不动画
            };
            let Some(bytes) = t.image.as_bytes(0) else {
                continue;
            };
            let luma = t.image.is_luma(0);
            let sz = t.image.size(0);
            let (w, h) = (sz.width.0 as u32, sz.height.0 as u32);
            if w == 0 || h == 0 {
                continue;
            }
            let bpp = if luma { 1u32 } else { 4u32 };
            let (dw, dh, px) = downsample_max(bytes, w, h, bpp, GRID_ROT_MAX_SRC_W);
            targets.push(GridRotateTarget {
                page: p,
                src: GridRotateSrc {
                    w: dw,
                    h: dh,
                    luma,
                    px,
                },
                anim: None,
                applied: false,
                last_step: None,
            });
        }
        if targets.is_empty() {
            return;
        }
        // 新旋转会话接管：旧动画（若有，含已 settle 等新栅格替换的残留）纹理转 pending_drops，
        // 防二次旋转替换时旧帧纹理泄漏残留（Arc 丢引用由 atlas 回收，显式下线更稳）。
        if let Some(old) = self.grid_rotate_anim.take() {
            for t in old.targets {
                if let Some(img) = t.anim {
                    self.pending_drops.push(img);
                }
            }
        }
        self.grid_rotate_anim = Some(GridRotateAnim {
            targets,
            quarter,
            started: cx.background_executor().now(),
        });
    }

    /// S2 旋转动画**每帧泵**（`ensure_window_grid` 内、render 前驱动）：
    /// - 摘除：该页新栅格已到（`grid_thumbs[page].bucket != 0` = S1 新图替换）、或
    ///   `grid_thumbs` 条目丢失（被逐出/回收）——摘除页的 anim 纹理转 `pending_drops`；
    ///   全部摘除 → 整会话移除（渲染 100% 回退 S1 路径）。
    /// - 余下未 applied 目标：`deg = quarter·90·t`（连续）或量化为 `round(N·t)/N` 步
    ///   （`VUICK_GRID_ROT_STEPS`）；t<1 → `rotate_bgra_angle` 每帧重建 ≤96px 纹理；
    ///   t≥1 → `transpose_quarter` **零采样精确转置**落定 + `applied=true`（单向不再回退
    ///   未旋旧图，此后只等待新栅格替换）。量化档同档（`last_step` 未变）不重建纹理。
    pub(super) fn pump_grid_rotate_anim(&mut self, cx: &mut Context<Self>) {
        let Some(mut anim) = self.grid_rotate_anim.take() else {
            return;
        };
        let now = cx.background_executor().now();
        let dt_ms = now.duration_since(anim.started).as_secs_f32() * 1000.0;
        // 时钟前进 ≥260ms → t 钳 1.0 → 终态零采样转置落定（applied 单向）。
        let t = ease_out_cubic((dt_ms / GRID_ROT_ANIM_MS).clamp(0.0, 1.0));
        let quarter = anim.quarter.rem_euclid(4) as u32;
        let steps = grid_rot_steps();
        // IM1：t≥1 = 终态帧 —— 量化同档跳过（同档不重建）**不得**吞本帧的终态转置 +
        // `applied=true`（单向落定）：末档 step 在 t 逼近 1 时圆整提前 ==steps，若 continue
        // 有 t≥1 仍命中 → applied 永不置位、终态停在量化末帧、永久 60fps 泵。
        let reached_final = t >= 1.0;
        // 摘除已完成目标（read grid_thumbs，独立字段借用；stale 逆序 remove）。
        let mut stale = Vec::with_capacity(anim.targets.len());
        for (i, tgt) in anim.targets.iter().enumerate() {
            let done = match self.grid_thumbs.get(&tgt.page) {
                Some(gt) => gt.bucket != 0, // S1 新图替换
                None => true,               // 条目丢失（逐出/回收）
            };
            if done {
                stale.push(i);
            }
        }
        for &i in stale.iter().rev() {
            if let Some(img) = anim.targets.remove(i).anim {
                self.pending_drops.push(img);
            }
        }
        if anim.targets.is_empty() {
            return; // 空 → 不装回 = 整会话移除
        }
        for tgt in anim.targets.iter_mut() {
            if tgt.applied {
                continue;
            }
            let (deg, step) = if steps > 1 {
                let step = (t * steps as f32).round().clamp(0.0, steps as f32) as u32;
                // IM2：中间量化弧用**有符号** quarter（−1=CCW 走短弧 −90°·k/N；+1 与
                // rem_euclid 恒同）。`rotate_bgra_angle` 内部 rem_euclid 归一，近 ±90° 归一成
                // 同向整数步；精确终态由下方 t≥1 的 transpose（`quarter.rem_euclid(4)`）兜底。
                (
                    anim.quarter as f32 * 90.0 * (step as f32 / steps as f32),
                    Some(step),
                )
            } else {
                (anim.quarter as f32 * 90.0 * t, None)
            };
            // IM1：量化同档跳过重建只在 t<1（reached_final 前）。t≥1 必走下方 transpose 落定
            // （+ applied 单向）——否则末档 continue 把终态转置吞掉，终帧停在量化末帧非精确角、
            // applied 永不置位、永久 60fps 泵。
            if steps > 1 && !reached_final && tgt.last_step == step {
                continue; // 量化档同档不重建纹理
            }
            tgt.last_step = step;
            let luma = tgt.src.luma;
            let (ow, oh, px) = if reached_final {
                transpose_quarter(&tgt.src.px, tgt.src.w, tgt.src.h, luma, quarter as u8)
            } else {
                rotate_bgra_angle(&tgt.src.px, tgt.src.w, tgt.src.h, luma, deg)
            };
            if let Ok(img) = crate::pdf::wrap_render_image(px, ow, oh, luma) {
                if let Some(old) = tgt.anim.replace(img) {
                    self.pending_drops.push(old);
                }
                if reached_final {
                    tgt.applied = true;
                }
            }
        }
        self.grid_rotate_anim = Some(anim);
    }
}
