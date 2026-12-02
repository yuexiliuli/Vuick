//! PDF 阅读器子模块：常态/快速/占位瓦片与封面调度 + 可见几何 + 瓦片规划收敛点。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。

#![allow(clippy::too_many_arguments)]

use super::super::*;

impl PdfViewer {
    // ---- 常态瓦片调度（可见窗 ±1 邻居）----

    /// 常态瓦片调度：为可见页推算视口相交的瓦片网格区间，惰性作废旧密度瓦片，
    /// 按「离视口中心远近」排序后向 worker 派发（[`TILE_INFLIGHT`] 节流）。
    pub(crate) fn schedule_tiles(
        &mut self,
        window: &Window,
        start: usize,
        end: usize,
        page_width: f32,
        scale_factor: f32,
        scroll_y: f32,
    ) {
        let viewport_h = f32::from(self.scroll.bounds().size.height);
        let tile_size = TILE_SIZE;
        // 先量「想看的窗」[真正的可见页 ±1 邻居]（与封面同源）：瓦片与封面都只服务这一窗。
        // `start..=end` 来自 `keep_window`、含 MARGIN 页；滚得更远的页**不再预取瓦片/封面**
        // ——滚动越过的页即时回收，驻留内存不再随文档长度增长（MARGIN 页到眼前自然进窗
        // 再按需渲染，由封面/瓦片补上）。
        let (vis_first, vis_last) =
            self.visible_page_span(start, end, scroll_y, viewport_h, page_width, window);
        let vis_first = vis_first.unwrap_or(start);
        let vis_last = vis_last.unwrap_or(end);
        let first = vis_first.saturating_sub(1);
        let last = (vis_last + 1).min(self.dims.len().saturating_sub(1));
        // **F2 封面单向预取（收窄驻留窗）**：封面请求与驻留窗收窄为「可见页 + 滚动方向
        // 前瞻 1 页」。方向未知（初始未滚动，`scroll_dir==0`）→ 退化为旧保守对称窗
        // （可见页 ±1），首开/缩放帧不缩水。
        //
        // **回看/反向清晰度（评审 D1 修正，注意非「瓦片全程兜底」）**：封面可负担页
        // （典型 A4）因 T1 跳瓦片从不产生瓦片，封面到位又把 mid/thumb 回收 → 反向微调
        // 滚动（overshoot 一档再回）时，方向翻位刚退位的那一页若直接丢封面就「无底图闪
        // 加载中」。故退位页封面**转存为有界 `prev_cover` 桥底图**（`evict_covers` 的
        // `retire` 分支，同一时刻至多 1 张），反向重读该页期间底图链 cover→prev_cover→
        // mid→thumb 恒非空。仅地缘上相邻的退位页有桥；更远窗外页（≥2 页）回翻重渲期间
        // 仍可能瞬时落「加载中」（既有行为，不在本兜底范围）。
        let (cover_first, cover_last) = match self.scroll_dir {
            1 => (
                vis_first,
                (vis_last + 1).min(self.dims.len().saturating_sub(1)),
            ),
            -1 => (vis_first.saturating_sub(1), vis_last),
            _ => (first, last),
        };
        // 方向翻位时的「退位页」= 反方向一侧刚出窗的那一页（其封面转存有界 prev_cover）。
        // 对称退化窗（dir=0）两侧邻居都在窗内 → 无退位页。
        // ⚠️ 必须用 checked_sub/add（惰性求值）：走值语义的 `(p>0).then_some(p-1)` 会**先**算
        // `p-1`，p==0 时 debug 下直接算术下溢 panic（首帧滚动到页 0 即触发）。
        let retire = match self.scroll_dir {
            1 => cover_first.checked_sub(1),
            -1 => cover_last.checked_add(1).filter(|&p| p < self.dims.len()),
            _ => None,
        };
        let center = (start + end) / 2;

        // 惰性失效：缩放/DPI 已变 → 清该页旧密度瓦片（在途旧密度结果由 scale 守卫丢弃）。
        // 与瓦片规划解耦成独立一遍：失效只写（账随槽位走，见 `Slot::tile_bytes`）、
        // 规划只读（[`super::PdfViewer::plan_tiles_in_window`]），互不串扰。
        for page in first..=last {
            let scale = render_scale(
                self.page_card_display_w(page),
                scale_factor,
                self.dims[page].0,
            );
            let slot = &mut self.slots[page];
            if (slot.tile_scale - scale).abs() > 1e-4 {
                let old_bytes = slot.tile_bytes;
                slot.tile_bytes = 0;
                self.tile_bytes = self.tile_bytes.saturating_sub(old_bytes);
                for (_, ts) in slot.tiles.drain() {
                    self.pending_drops.push(ts.image);
                }
                slot.tile_scale = scale;
            }
        }
        // 瓦片规划（与快速拖动占位的瓦片预热共用同一份几何，见 `plan_tiles_in_window`）：
        // **T1**：`plan_tiles_in_window` 会跳过「封面 affordable 且与瓦片同密度」的页
        // （封面将整页一次到位），只有「封面不可负担/被 COVER_SCALE_CAP 截断的底图+精修」
        // 页才产生瓦片——首屏不再出现「同页瓦片先派 + 同密度封面后到再整体作废」的双渲。
        let mut need = self.plan_tiles_in_window(
            first..=last,
            center,
            page_width,
            scale_factor,
            scroll_y,
            viewport_h,
            window,
        );

        // 瓦片（**先派**，仅「封面不可负担」的页）：可见页瓦片先进 worker 队列 → 停稳瞬间
        // 可见条带每片 ~2-8ms 逐片出图、首片 ~5ms 就清晰。**保持封面后派**：worker 的
        // render_q 是严格 FIFO，把大封面排到瓦片前面会阻塞「底图+精修」的细瓦片（static_gate
        // 无真机 sleep 的 300 帧停不稳即此类）。T1 的「同页不双渲」由规划跳过保证，与派发
        // 先后无关。
        if need.is_empty() {
            if timing_view() {
                eprintln!(
                    "[{:.1}ms] [VIEW-SCHED] need empty pending_t={}",
                    crate::pdf::timing_ms(),
                    self.pending_tiles.len()
                );
            }
            self.settle_tile_burst = false;
        } else {
            // 靠近视口的瓦片先渲染（正在看的那片先填）
            need.sort_by_key(|&(_, _, _, d)| d);
            let worker = self.worker.clone().unwrap();
            // #5 收口一次性出清：防抖到期收口帧（cur>4 cap 截断、纯瓦片供给页）把单一
            // [`TILE_INFLIGHT`]=6 临时抬到 [`config::pdf::SETTLE_TILE_BURST_MAX`]，可见瓦片
            // 一次入队 → 高倍收口不再 3-6 帧逐片雾窗。只抬**在途**不增驻留（TILE_CACHE_BYTES
            // 不变）；普通滚动恒 false（语义不变）。`settle_burst` 每帧即清：只在收口当帧突发，
            // 尾片回落常态节流。`settle_tile_burst_dispatch` 取**最近一次突发帧**的净超量
            // （每突发帧前置零再累加；headless 断言「出清预算到位」的确定性证据，不依赖 worker）。
            let (budget, burst) = if self.settle_tile_burst {
                let b = config::pdf::SETTLE_TILE_BURST_MAX.saturating_sub(self.pending_tiles.len());
                self.obs.settle_tile_burst_dispatch = 0;
                (b, b.saturating_sub(TILE_INFLIGHT))
            } else {
                (TILE_INFLIGHT.saturating_sub(self.pending_tiles.len()), 0)
            };
            self.settle_tile_burst = false;
            if burst > 0 {
                self.obs.settle_tile_burst_dispatch += burst as u64;
            }
            for (page, row, col, _) in need.into_iter().take(budget) {
                let scale = render_scale(
                    self.page_card_display_w(page),
                    scale_factor,
                    self.dims[page].0,
                );
                let rx = worker.request_tile(
                    self.doc_id,
                    TileRequest {
                        page,
                        scale,
                        tile_size,
                        row,
                        col,
                    },
                    self.nav_gen,    // L2.2：发送时打戳当前导航世代
                    self.zoom_epoch, // Z2：发送时打戳当前缩放世代
                );
                self.obs.raster_reqs += 1; // 切档不重栅回归计数
                self.obs.tile_reqs += 1; // T1 首屏「封面 vs 瓦片」构成计数
                self.pending_tiles
                    .insert((page, row, col), (scale, self.nav_gen, rx));
            }
        }

        // 封面（**后派**，`schedule_covers` 内含 evict）：**只服务封面窗 [cover_first..=cover_last]**
        // （可见页 + 滚动方向前瞻 1 页；非 MARGIN 全窗——否则候选页数超驻留上限 → 换页风暴）。
        // 请求窗与 `evict_covers` 驻留窗一致，避免「派了即逐」。中心页优先出队。**T1**：封面与
        // 瓦片同密度的页因规划跳过已无瓦片，封面即是该页唯一供给 → 无同页双渲。
        // **F4/A 兜底（评审 F1 修正：不可与封面同帧双渲）**：封面**派完之后**再给「可见且
        // 封面机不可负担/封面在途预算卡满未能派发」的页补一枚 L0 缩略——worker 每轮先
        // render_q 后 thumb_q（parser.rs），同帧「缩略+封面」时封面先渲、缩略非但没先填窗反成
        // 同页双渲浪费。故缩略**只服务「封面真的不会马上来」的页**：本帧已被 `schedule_covers`
        // 派封面（或更早在途）的页由 `pending_cover` 守卫跳过；封面可负担且预算有空 → 封面
        // 必然马上派到，缩略即是双渲冗余，同样跳过。缩略实际兜底的正是「封面不可负担
        // （病理性页）或封面在途预算卡满」这两类空窗。封面到位时 `collect_cover_results`
        // 顺带下线缩略（F2 既有语义）。只服务真正可见页（不铺 MARGIN 缓冲页，避免缩略驻留
        // 超 `THUMB_CACHE_PAGES`）。
        let center_vis = (vis_first + vis_last) / 2;
        let wrap_w = self.wrap_width(window, page_width);
        self.schedule_covers(
            cover_first,
            cover_last,
            center_vis,
            retire,
            scroll_y,
            viewport_h,
            wrap_w,
            page_width,
            scale_factor,
        );
        self.schedule_thumb_backdrops(vis_first, vis_last, page_width, scale_factor);
    }

    /// F4/A：常态 `schedule_tiles` 主路径的**缩略待底图补发**（评审 F1 修正后语义）——在
    /// `schedule_covers` **之后**调用，只对「封面真的不会马上来」的**可见**页派一枚 L0 缩略
    /// （~1-5ms/页）：封面不可负担（病理性超预算页）或封面在途已占满 [`COVER_INFLIGHT`]、
    /// 本帧未给该页派封面（也非更早在途）→ 页卡有缩略先显（底图链 cover→prev_cover→廊封面→
    /// mid→thumb，缩略即最后兜底），`collect_cover_results` 在封面最终到位时顺带下线缩略。
    /// **杜绝同页 cover+thumb 双渲（T1 纪律）**：本帧已被派封面（`pending_cover` 含该页）的页
    /// 直接跳过；封面可负担且封面在途预算未满 → 封面必然马上到，缩略即双渲冗余也跳过。
    /// `MAX_THUMB_INFLIGHT` 独立额度。只服务可见页（不铺 MARGIN 缓冲页）。
    pub(crate) fn schedule_thumb_backdrops(
        &mut self,
        vis_first: usize,
        vis_last: usize,
        _page_width: f32,
        scale_factor: f32,
    ) {
        if self.pending_thumb.len() >= MAX_THUMB_INFLIGHT {
            return;
        }
        let Some(worker) = self.worker.clone() else {
            return;
        };
        let mut budget = MAX_THUMB_INFLIGHT - self.pending_thumb.len();
        let cover_inflight_full = self.pending_cover.len() >= COVER_INFLIGHT;
        for page in vis_first..=vis_last {
            if budget == 0 {
                break;
            }
            // ① 封面本帧已派 / 更早在途 → 缩略跳过（不双渲）。排在 schedule_covers 之后，
            //    `pending_cover` 已含本帧所有封面派发，正是「同帧 cover+thumb 双渲」的守门。
            if self.pending_cover.contains_key(&page) {
                continue;
            }
            let dim = self.dims[page];
            let cscale = cover_scale(dim, self.page_card_display_w(page), scale_factor);
            // ② 封面可负担且封面在途预算未满 → 封面必然马上派到（下帧/本帧即补），缩略是冗余。
            //    只有「封面不可负担」或「COVER_INFLIGHT 满、本帧派不到它」才落到缩略兜底。
            if cover_affordable(dim, cscale) && !cover_inflight_full {
                continue;
            }
            let slot = &self.slots[page];
            let has_base = slot.cover.is_some()
                || slot.mid.is_some()
                || slot.thumb.is_some()
                || slot.prev_cover.is_some()
                || slot.prefetch_cover.is_some();
            if has_base || slot.thumb_loading || slot.mid_loading {
                continue;
            }
            self.slots[page].thumb_loading = true;
            let rx = worker.request_thumb(self.doc_id, page, self.nav_gen, self.zoom_epoch); // L2.2 enqueue-n_gen
            self.obs.raster_reqs += 1; // 切档不重栅回归计数
            self.pending_thumb.insert(page, (self.nav_gen, rx));
            budget -= 1;
        }
    }

    /// 封面派发（`schedule_tiles` 停稳帧 与 `schedule_fast_covers` 中速带共用）：只服务封面窗
    /// [cover_first..=cover_last]，按离可见中心 `center_vis` 近远排序、`COVER_INFLIGHT` 封顶。
    /// 缩放过期封面移入 `prev_cover` 过渡桥再重派新密度；派后 `evict_covers` 维护封面驻留窗 +
    /// 方向退位页转存有界桥（F2）。封面 = 满显示密度整页（`cover_scale == render_scale`），
    /// 一渲铺满、逐片锐化——「滚动即清晰」的中速带主战场。
    ///
    /// **P1 ③（邻居降密）**：封面密度按该页**是否真可见**分档——可见页（页与视口 bbox
    /// 相交）满密度；封面窗内的滑入/滑出邻居页（`page_visible_rect` 为 None）降到
    /// [`config::pdf::COVER_SCALE_CAP_NEIGHBOR`]（默认 2.0）档，A4 每张从 ~31MB 落到
    /// ~2MB 量级。邻居入视瞬间：`cover_scale` 与当前满密度不等 → 既有 stale→prev_cover 桥
    /// + 满密度重派无缝接管，无闪白（`cover_retire_bridge` 类测试守卫不变）。
    fn schedule_covers(
        &mut self,
        cover_first: usize,
        cover_last: usize,
        center_vis: usize,
        retire: Option<usize>,
        scroll_y: f32,
        viewport_h: f32,
        wrap_w: f32,
        page_width: f32,
        scale_factor: f32,
    ) {
        let cover_worker = self.worker.clone().unwrap();
        let mut cover_order: Vec<usize> = (cover_first..=cover_last).collect();
        cover_order.sort_by_key(|&p| (p as i64 - center_vis as i64).unsigned_abs());
        // **T1（首屏封面密度收口）**：封面窗页在本帧**全无真可见页**（`page_visible_rect` 全
        // None）时，整窗跳过封面派发——这是 Facing 冷开生效前与连续冷开首帧共有的「几何未
        // 就绪」帧（视口尚未排布/分页快照未装配）：照常派发只会落到「邻居降档
        // min(full, COVER_SCALE_CAP_NEIGHBOR)」档，随后几何就绪同一页转满密度 →
        // stale→prev_cover→重派双渲（首屏空转 ~2-3 枚栅格，`cover_re_renders` 见证）。
        // 跳过仅影响本帧封面派发：占位底/瓦片兜底在调度器可见判定下独立运作（首 1-2 帧仍
        // 铺 L0/L0.5 底），几何就绪后按满密度直接派，不再经历「邻居降档 → 满密度」双渲。
        // **只在「无任何真可见页」的帧跳过**：连续稳态封面窗恒含真可见页（视口总覆盖某些
        // 页）永不触发——连续正常封面流不受影响（`cover_retire_bridge`/Fast 封面回归不变）；
        // 分页/Facing 态同理只在空视口帧跳过，命中 Facing 冷开生效前的连续残余帧（T1
        // 观测点，见 `t1_facing_cold_open_skips_all_none_cover_window`）。「全 None」为
        // 天然语义，无帧计数去抖副作用。
        // 帧内同参去重（包1 1c）：封面窗 [cover_first..=cover_last] 内逐页「真可见」
        // 判定（`page_visible_rect` 纯同参）**一次**算好，作下方全 None 判定 + 逐页密度
        // 分档共用。原先 `.any` 扫描 + 主循环各判一遍；短路得失精确对比（K153 语义不变）：
        // - 全 None 帧：旧 `.any` 本就扫满全部 N 页（无真可见页不短路）且主循环被早退跳过
        //   → rect 次数与新版持平 N（不劣）；
        // - 有可见页且首个可见位为 k：旧实现付 (k+1) 次 any 扫描 + 主循环再 N 次 =
        //   N+(k+1)；新实现恒每页 1 次 = N → **严格更少**（省 k+1）。
        let cover_vis: Vec<bool> = (cover_first..=cover_last)
            .map(|p| {
                self.page_visible_rect(p, scroll_y, viewport_h, page_width, wrap_w)
                    .is_some()
            })
            .collect();
        let window_all_none = cover_vis.iter().all(|&v| !v);
        if window_all_none {
            // 跳过本帧封面派发；封面驻留窗维护照常（窗外旧封面回收/退位桥，下帧接管）。
            self.evict_covers(cover_first, cover_last, retire);
            return;
        }
        for page in cover_order {
            // R4：已降级/降级候选页不派封面——已降级页显示由均匀 0.5 preview/既有底图链供给
            // （瓦片调度同源跳过）；候选页（预算触顶静态计数中）也不派，避免「candidate 期间
            // 重派 cap cover → activation 的 preview 派发被 pending_cover 挡住」的互相挡住
            // （且其显示由既有底图链经 settle 门控统一，宁均匀不格子）。
            if self.degraded.contains(&page) || self.degrade_frames.contains_key(&page) {
                continue;
            }
            let dim = self.dims[page];
            // **P1 ③**：按「真可见」分档密度——可见页满密度；仅露角/窗外邻居（有封面窗内
            // 但不可见）降档，低驻留同时靠既有桥机制无缝接管（见方法注释）。cover_vis 复用
            // 上方全窗口一次扫描（包1 1c），不再逐页重调 `page_visible_rect`。
            let cscale = {
                let full = cover_scale(dim, self.page_card_display_w(page), scale_factor);
                if cover_vis[page - cover_first] {
                    full
                } else {
                    full.min(config::pdf::COVER_SCALE_CAP_NEIGHBOR)
                }
            };
            // 缩放过期（缩放/DPI 已变）→ 旧封面移入 `prev_cover` 作 CSS 拉伸兜底底图
            // （不再立即下线：本帧渲染还靠它铺满新页宽，防「Ctrl+滚轮缩放」闪「加载中」）。
            // `cover` 置空 → 下方按新密度重派封面，新封面到位后取代并下线旧封面。
            // 含「可见↔邻居」档间翻转：入视（邻居 2.0 → 满密度）与退位（满密度 → 邻居 2.0）
            // 都经同一 stale→桥→重派通道，无闪白。**T1 重派计数**：stale→桥→重派每触发
            // 一次 +1（同页双渲见证），Facing 冷开回归断言其 ≤ 既有无守卫基线（见
            // `t1_facing_cold_open_skips_all_none_cover_window`）。
            if let Some(slot) = self.slots.get_mut(page) {
                let stale = slot.cover.is_some() && (slot.cover_scale - cscale).abs() > 1e-4;
                if stale && let Some(old) = slot.cover.take() {
                    slot.prev_cover = Some(old);
                    self.obs.cover_re_renders += 1;
                }
            }
            // 整页不超预算 且 无封面 且 未在途 → 派发（W2：封面已拉黑页跳过——不盲目重试，
            // 该页由瓦片供给）。**S5 防环**：仅「S5 刚回收的高倍页」（`cover_scale` 已被
            // retire 置 0 且瓦片在位）跳过封面重派——否则 S5 回收后下一帧又会重派 cover，
            // 形成「回收→重派→渲染→再回收」死环；普通「瓦片在位」页照常由封面接管
            // （`cover_serves_tile_density` 由 plan_tiles_in_window 决定是否 skip 瓦片）。
            if !self.cover_blacklist.contains(&page)
                && cover_affordable(dim, cscale)
                && self.slots[page].cover.is_none()
                && !self.pending_cover.contains_key(&page)
                && self.pending_cover.len() < COVER_INFLIGHT
                && (self.slots[page].cover_scale.abs() > 1e-4 || self.slots[page].tiles.is_empty())
            {
                if timing_view() {
                    eprintln!(
                        "[{:.1}ms] [VIEW-COVER-REQ] page={page}",
                        crate::pdf::timing_ms()
                    );
                }
                let rx = cover_worker.request_render(
                    self.doc_id,
                    RenderRequest {
                        page,
                        scale: cscale,
                    },
                    self.nav_gen,
                    self.zoom_epoch,
                ); // L2.2+Z2 stamp
                self.obs.raster_reqs += 1; // 切档不重栅回归计数
                self.obs.cover_reqs += 1; // T1 首屏「封面 vs 瓦片」构成计数
                // 记录**请求时** recolor 世代（NIT：旧世代请求的失败不拉黑，语义纯净）。
                // L2.4：记录导航世代 nav_gen（大跳世代推进时按世代清旧条目、预算立即释放）。
                self.pending_cover
                    .insert(page, (cscale, self.recolor_epoch, self.nav_gen, rx));
            }
        }
        self.evict_covers(cover_first, cover_last, retire);
    }

    /// 页 `page` 在当前视口内**可见**的卡片局部矩形 `(x0, y0, x1, y1)`（CSS px），
    /// 已夹在页内；完全不可见（滚出窗口/水平溢出）→ `None`。与 `hit_test` 用同一套
    /// 坐标链（窗口 → 滚动 → wrap → 去列左偏移），保证"圈中的瓦片 = 正在看的瓦片"。
    pub(crate) fn page_visible_rect(
        &self,
        page: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        wrap_w: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        #[cfg(debug_assertions)]
        super::geom_evals::RECT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 分页页拍（R5）：可见矩形 = `paged_display_rect(page)`（唯一显示矩形源，水平按视口
        // 居中）与视口 `(0,0,vw,vh)` 求交（内容显示坐标，`scroll_y` = 内容顶 −offset.y），
        // 返回**页内局部显示 px**（与连续分支同姿势）。无分页快照 → 不可见（调度侧按 None 跳，
        // 防止按连续几何误判）。
        if self.paged_mode_active() {
            let rect = self.paged_display_rect(page)?;
            let (card_left, card_top, card_w, card_h) = (rect.x, rect.y, rect.w, rect.h);
            // **Facing 横向滚动补偿（对齐连续分支）**：分页高倍横向溢出（spread>视口，恒溢出）
            // 时 `scroll.offset().x` 可 ≠0；若不扣 `−scroll.offset().x`，派发/组齐/S5 对账全按
            // x=0 切片、与真实屏显切片错开 → 可见区 1:1 瓦片永不到 → 屏显在 mosaic/旧底与
            // 「对错切片判组齐→清 mosaic→可见区露底」间横跳（>500% 闪烁根因之一）。
            let off_x = f32::from(-self.scroll.offset().x);
            let viewport_w = f32::from(self.scroll.bounds().size.width);
            let vx0 = (off_x - card_left).clamp(0.0, card_w);
            let vx1 = (off_x - card_left + viewport_w).clamp(0.0, card_w);
            let vy0 = (scroll_y - card_top).clamp(0.0, card_h);
            let vy1 = (scroll_y + viewport_h - card_top).clamp(0.0, card_h);
            if vx1 <= vx0 || vy1 <= vy0 {
                return None;
            }
            return Some((vx0, vy0, vx1, vy1));
        }
        let top = self.page_tops.get(page).copied()?;
        let dim = self.dims.get(page).copied()?;
        let disp_h = display_height(dim, page_width);
        let vy0 = (scroll_y - top).clamp(0.0, disp_h);
        let vy1 = (scroll_y + viewport_h - top).clamp(0.0, disp_h);
        if vy1 <= vy0 {
            return None;
        }
        // 连续列水平原点 = `column_left + x_zoom_offset`（非溢出鼠标缩放偏移，与渲染/命中同口径）。
        let col_left = column_left(wrap_w, page_width) + self.x_zoom_offset;
        let off_x = f32::from(-self.scroll.offset().x);
        let viewport_w = f32::from(self.scroll.bounds().size.width);
        let vx0 = (off_x - col_left).clamp(0.0, page_width);
        let vx1 = (off_x - col_left + viewport_w).clamp(0.0, page_width);
        if vx1 <= vx0 {
            return None;
        }
        Some((vx0, vy0, vx1, vy1))
    }

    /// 真正**可见**页首/尾（`page_visible_rect` 非空页），排除 [`keep_window`] 的 MARGIN
    /// 缓冲页——`schedule_tiles`（封面向导的窗）与 `schedule_placeholders`（瓦片预热）共用，
    /// 收敛两处原各写一份的可见页首尾扫描。
    pub(crate) fn visible_page_span(
        &self,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        window: &Window,
    ) -> (Option<usize>, Option<usize>) {
        let wrap_w = self.wrap_width(window, page_width);
        let mut vis_first: Option<usize> = None;
        let mut vis_last: Option<usize> = None;
        for page in start..=end {
            if self
                .page_visible_rect(page, scroll_y, viewport_h, page_width, wrap_w)
                .is_some()
            {
                vis_first.get_or_insert(page);
                vis_last = Some(page);
            }
        }
        (vis_first, vis_last)
    }

    /// 瓦片规划**收敛点**：与 [`super::PdfViewer::schedule_placeholders`] 的瓦片预热共用同一份几何
    /// （两侧逐像素一致、收敛一处即消错位源）。对 `pages` 区间逐页推算「视口相交 +
    /// TILE_MARGIN 缓冲」的瓦片网格，去重（已在 `slot.tiles` / 在途 `pending_tiles`），
    /// 并按「离 `center` 远近 + 离网格中心行远近」打分，返回 `(page, row, col, d)` 待派集合。
    ///
    /// - `center` 由调用方给出：常态调度用它算 `keep_window` 区间的算术中心，快速拖动
    ///   占位预热用它算可见页中心（两侧本就不同，属调用方窗口语义，不入本函数）。
    /// - 整页封面同密度在位 → 该页瓦片冗余（跳过，省渲染与内存），判据与两侧完全一致。
    /// - 密度失效的清除是**副作用**（改 `slot.tiles` 与槽位账目 `Slot::tile_bytes`），
    ///   由调用方规划前单独做；本函数只读 `slots` / `pending_tiles`。
    /// - `pub(crate)`：lib.rs 的「静止必收敛」回归复用本函数作唯一几何权威（零重实现）。
    pub(crate) fn plan_tiles_in_window(
        &self,
        pages: std::ops::RangeInclusive<usize>,
        center: usize,
        page_width: f32,
        scale_factor: f32,
        scroll_y: f32,
        viewport_h: f32,
        window: &Window,
    ) -> Vec<(usize, u32, u32, u64)> {
        let wrap_w = self.wrap_width(window, page_width);
        let mut need: Vec<(usize, u32, u32, u64)> = Vec::new();
        for page in pages {
            let dim = self.dims[page];
            // R4：预算触顶的降级候选/已降级页（`update_tile_budget_and_degrade` 维护）——
            // 不再派瓦片。已降级页由均匀 0.5 底提供显示；候选页（静态计数中）显示由既有
            // cap 封面整页统一底提供，两者都不再「派→逐→重派」震荡。
            if self.degrade_frames.contains_key(&page) || self.degraded.contains(&page) {
                continue;
            }
            // B 线／K153：瓦片/封面密度与可见矩形对账全部走页卡显示尺寸（分页 = cell 宽×zoom、
            // 连续 = page_width）单一几何链 `page_tile_window`（与 budget/evict 同源，disp_h =
            // `page_card_display_size(page).1`，token=同参同值）。
            let Some((card_w, _disp_h, scale, _bmp, _rect, (r0, c0, r1, c1))) =
                self.page_tile_window(page, scroll_y, viewport_h, page_width, wrap_w, scale_factor)
            else {
                continue;
            };
            // 整页封面已在当前密度下覆盖整页 → 该页瓦片全部冗余，**不再派发**（省渲染与
            // 内存：封面即全页锐化底图，瓦片只服务于「无封面/封面被密度上限截断」的页）。
            // **T1：封面 affordable 且与瓦片同密度**（`cover_scale == scale`，封面可整页
            // 一次到位取代瓦片）的页**在封面真的在槽/在途时**同样跳过瓦片——这类页由
            // `schedule_tiles` 的同帧封面派发供给（瓦片跳过后封面即该页唯一栅格），首屏/
            // 翻页不再出现「瓦片先派 + 同密度封面后到再作废」的双重栅格。本函数
            // 是 `schedule_tiles` 与快速拖动减速预热 `schedule_placeholders` 的共用几何，
            // 后者因此也不会在停稳前预派这类页的瓦片（避免补封面时双渲）。仅当封面密度被
            // COVER_SCALE_CAP 截断（`cscale < scale`，超高倍率「底图+精修」——瓦片更细）
            // 或页位图超 COVER_SIZE_BUDGET（纯瓦片路径）时，才继续按瓦片派发。
            let cscale = cover_scale(dim, card_w, scale_factor);
            // **D cap 刀刃稳健化**：密度判定用 `cover_serves_scale`（含 cap 邻域等效区间
            // `[COVER_SCALE_CAP, COVER_DENSITY_EPS_ZOOM]` 强制 cover-served）——3.99 vs 4.02
            // 跨 cap 两翼的 LOD 决策不再一个 cover(锐) 一个瓦片(糊) 翻转（见布局层纯函数）。
            let cover_serves_tile_density = cover_affordable(dim, cscale)
                && crate::pdf::layout::cover_serves_scale(cscale, scale);
            // **伪机制根治**：skip_covered 必须「封面真的在槽/在途」才成立——仅凭
            // cover_serves_tile_density（hypothetical「封面 affordable && 能等效瓦片密度」）
            // 就跳瓦片：真机封面渲染被丢/失败/逐出而未到位（headless 单 worker 封面瞬达
            // 掩盖）时，该页瓦片也被跳 → 停在低密底图、零在途、静止冻结（糊），只能靠
            // 再次缩放强制重渲。故 skip = 封面**在槽**（`cover_scale ≈ cscale`）**或**在途
            // （`pending_cover` 含该页且请求密度 = 当前 cscale——旧密度在途结果到后会被
            // `collect_cover_results` 密度守卫丢弃，不能作数）；封面缺失即 fall-through 派
            // 当前密度 1:1 瓦片兜底，瓦片成为最终锐利供给。
            // - 与既有 T1/同密度语义：schedule_covers 同帧对 affordable 页派封面，仅「在槽/
            //   在途」页才跳瓦片 → 封面先行主路径的「不双渲」不变；封面缺失页的瓦片由
            //   TILE_INFLIGHT/budget 自理，封面到位后 `collect_tile_results`/`evict_tiles`
            //   的「同密度封面冗余」自动回收，不长期双驻留。
            // - 与 S5 回收（`cover_scale==0` + 瓦片在位）不冲突：S5 页 cover_scale=0 ≠ cscale
            //   → 在槽判定失败 → 派瓦片（正是「cover 已回收、1:1 瓦片接管」的应有供给）。
            // - **W2**：封面持续失败的页（`cover_blacklist`）天然在槽/在途都缺 → 回退瓦片
            //   核发（否则封面永不再派而瓦片又永远跳过 → 页面停在占位/模糊）。
            let cover_in_slot = self.slots[page].cover.is_some()
                && (self.slots[page].cover_scale - cscale).abs() <= 1e-4;
            let cover_inflight = self
                .pending_cover
                .get(&page)
                .is_some_and(|(ps, _, _, _)| (ps - cscale).abs() <= 1e-3);
            let skip_covered = !self.cover_blacklist.contains(&page)
                && cover_serves_tile_density
                && (cover_in_slot || cover_inflight);
            if skip_covered {
                continue;
            }
            let mid_row = (r0 + r1) / 2;
            for row in r0..=r1 {
                for col in c0..=c1 {
                    if self.slots[page].tiles.contains_key(&(row, col))
                        || self.pending_tiles.contains_key(&(page, row, col))
                    {
                        continue;
                    }
                    let d = (page as i64 - center as i64).unsigned_abs() * 1_000_000
                        + (row as i64 - mid_row as i64).unsigned_abs();
                    need.push((page, row, col, d));
                }
            }
        }
        need
    }

    // ---- 快速拖动占位（F3：中速带满密度封面优先）----

    /// 批S1 P1：Fast 带封面派发/驻留的**动态 horizon**（页，相对当前可见中心）。评审反例——
    /// 连续模式缩放到单屏 ≥8 页可见时（如 zoom≈0.12、vis=0..7、center=3），固定 3 页 horizon 会把
    /// **真可见页**（页 7 距中心 4）排除在派发窗外、且 `pending_cover.retain`/`evict_covers` 摘除其
    /// 在途封面 → 风暴期边缘可见页降级糊占位。有效 horizon 须与「Fast 带可见跨页宽」耦合：
    /// `max(固定基线 [`config::pdf::FAST_COVER_HORIZON_PAGES`], 可见页数.div_ceil(2) + 1)`——
    /// 覆盖全部可见页 + 边缘前瞟 1 页，同时仍以视口为界（不随缩放无限扩），不派已滚走页
    /// （never-start 主旨不损）。**纯函数**（`view::tests` 的契约测试直接断言其不变量）。
    pub(crate) fn fast_cover_horizon_pages(visible_pages: usize) -> usize {
        config::pdf::FAST_COVER_HORIZON_PAGES.max(visible_pages.div_ceil(2) + 1)
    }

    /// 中速带（[`SpeedState::Fast`]）调度：**满密度封面优先**——为可见页 + 滚动方向前瞻 1 页
    /// 按 `schedule_covers` 派发整页锐化封面（复用停稳帧同一封面循环：cover_affordable + 在途
    /// 守卫 + [`COVER_INFLIGHT`] 预算 + F2 的 cover_first/cover_last 窗与退位桥），新进视口页
    /// 滚到哪清晰到哪，不再落 520/260 低清占位。**不派瓦片**（渲染队列不加活，防「封面堵在
    /// 瓦片之后」）。
    ///
    /// 对「封面不可负担」（病理性 > [`COVER_SIZE_BUDGET`] 的页）回退 `schedule_placeholders`
    /// 的中清/缩略占位（保留既有 LOD 路径作回退，不裸退「加载中」）。
    pub(crate) fn schedule_fast_covers(
        &mut self,
        window: &Window,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
    ) {
        // 封面窗与 `schedule_tiles` 同源（可见页 + 滚动方向前瞻 1；方向未知退对称 ±1）。
        let (vis_first, vis_last) =
            self.visible_page_span(start, end, scroll_y, viewport_h, page_width, window);
        let vis_first = vis_first.unwrap_or(start);
        let vis_last = vis_last.unwrap_or(end);
        let first = vis_first.saturating_sub(1);
        let last = (vis_last + 1).min(self.dims.len().saturating_sub(1));
        let (cover_first, cover_last) = match self.scroll_dir {
            1 => (
                vis_first,
                (vis_last + 1).min(self.dims.len().saturating_sub(1)),
            ),
            -1 => (vis_first.saturating_sub(1), vis_last),
            _ => (first, last),
        };
        // 批S1 never-start 的「当前可见中心」：在封面前瞻 1 页派发人眼最关心的点（`schedule_covers`
        // 内封面按距它远近排序）。
        let center_vis = (vis_first + vis_last) / 2;
        // **批S1 动态 horizon（评审 P1）**：有效 horizon 与「Fast 带可见跨页宽」耦合，而不是固定
        // 3 页——连续模式缩放到单屏 ≥8 页可见（如 900px 视口、页显示高 ≈110px、zoom≈0.15，
        // vis=0..7 时 center_vis=3，边缘可见页 7 距 4）时，固定 3 会把**真可见页**排除在派发窗外、
        // 且驻留剪枝把**在途可见页封面**摘除 → 风暴期边缘可见页降级为糊占位。
        // 状态恒等式：horizon = `FAST_COVER_HORIZON_PAGES.max(可见页数.div_ceil(2) + 1)`——
        // 可见页数 = vis_last - vis_first + 1；一半(上取整)+ 1 恰好覆盖「全部可见页 + 边缘前瞟
        // 1 页」，同时仍以视口为界（不随缩放无限扩），不派已滚走页（never-start 主旨不损）。
        // 可见页数 = vis_last - vis_first + 1 —— 有效 horizon = `max(固定基线 3, 可见页数.div_ceil(2)+1)`
        //（见 [`Self::fast_cover_horizon_pages`]，配套纯函数 + 契约测试）。
        let visible_len = vis_last - vis_first + 1;
        let fast_horizon = Self::fast_cover_horizon_pages(visible_len);
        // 【评审 P1 契约门（debug_assertions 生效）】：horizon 必须盖满全部可见页 + 前瞟 1——
        // 任何 ≥8 页可见的 Fast 带场景（本批多页可见判别式测试即跑此路径）回退到固定 3 即在此红。
        debug_assert!(
            fast_horizon >= visible_len.div_ceil(2) + 1,
            "批S1 P1：动态 horizon {fast_horizon} 未含可见页数 {visible_len} 的一半+1（回退固定 3 了？）"
        );
        // **批S1 never-start（Req 1，dispatch 侧）**：快速持续拖动期，把封面派发窗收窄到
        // 「当前可见中心 ± `fast_horizon`」——更远的已滚走页封面**不进队**（不是进队后再被 drop）。
        // 常态 Fast 带封面窗（可见页 + 前瞻 1）本就落在此 horizon 内（≥ 可见页数一半+1 的推导），
        // 本收窄只对**退化宽窗**（可见 span 为空退 `(start, end)`、方向未知退对称 ±MARGIN 等）
        // 起结构性拦截：风暴期间绝不因宽窗把已滚走页封面派进 worker FIFO 挤占渲染（可见页饿死
        // 根源）。收窄同步约束 `schedule_covers` 末尾的 `evict_covers` 驻留窗 → 超出 horizon 的
        // 旧封面照常回收（不因此扩驻留）。
        let cover_first = cover_first.max(center_vis.saturating_sub(fast_horizon));
        let cover_last =
            cover_last.min((center_vis + fast_horizon).min(self.dims.len().saturating_sub(1)));
        let retire = match self.scroll_dir {
            1 => cover_first.checked_sub(1),
            -1 => cover_last.checked_add(1).filter(|&p| p < self.dims.len()),
            _ => None,
        };
        // **批S1 never-start（view 侧驻留，第 2 道结构门）**：风暴期把**在途封面**里「页已距当前
        // 可见中心 > `fast_horizon`」的条目摘除（rx drop → worker 若已渲完回传 send 静默失败；未渲
        // 的由边界世代步进在 dequeue 侧 drop）。作用：① `pending_cover` 恒 ≤ 当前中心 ±horizon
        // （已滚走页封面不占队/不占 `COVER_INFLIGHT` 预算）；② 预算立即让给当前可见页的新封面
        // → 当前页封面派得更快、停滚回账更快。只在 Fast 带本函数里做（Slow/Idle 的 `schedule_tiles`
        // 封面窗本就是可见 ±1，无此问题，语义不变——Req 4）。摘除的页若在 `retire` 桥窗口内由旧
        // 封面槽位/prev_cover 兜底，显示不闪白。
        // ⚠️ 与 dispatch 窗**共用同一 `fast_horizon`**（评审要求只改一处会留半套：窗放行边缘可见页
        // 而剪枝又摘除其封面 = 派了即逐）。
        self.pending_cover
            .retain(|page, _| center_vis.abs_diff(*page) <= fast_horizon);
        // ① 满密度封面（封面不可负担的页本循环自然跳过，不派）。封面窗已在上方收窄到
        // 「当前可见中心 ± 动态 horizon」（批S1 never-start 结构门），此处照常派发；占位（中清/缩略）
        // 在 ② 由 `schedule_placeholders` 独立派发（拖动期低清底链恒非空）。
        self.schedule_covers(
            cover_first,
            cover_last,
            center_vis,
            retire,
            scroll_y,
            viewport_h,
            self.wrap_width(window, page_width),
            page_width,
            scale_factor,
        );
        // ② 回退占位：仅「无封面/无封面在途」的页（封面满密度，占位是它的低价兜底，
        //    不重复占用）；已由 `schedule_covers` 派的页此处跳过。
        self.schedule_placeholders(window, start, end, scroll_y, viewport_h, scale_factor);
    }

    /// LOD 占位派发（中速带封面不可负担页的回退路径）：可见页派 L0.5 中清（比缩略图清晰，
    /// 可辨识标题/段落）、L0 缩略图（纯内存，无磁盘缓存）。**只为「无满密度封面（或在途）」
    /// 的页派发**——F3 起封面是中速带主供给，中清/缩略只给病理性超预算页兜底；停稳后常态
    /// 调度自动补齐瓦片、替换占位。旧「减速期瓦片预热」段随 F3 移除（中速带改派满密度封面，
    /// 停稳帧 `schedule_tiles` 补瓦片；派瓦片只会让封面排在瓦片之后、违背「滚到哪清晰到哪」）。
    pub(crate) fn schedule_placeholders(
        &mut self,
        _window: &Window,
        start: usize,
        end: usize,
        _scroll_y: f32,
        _viewport_h: f32,
        scale_factor: f32,
    ) {
        let worker = self.worker.clone().unwrap();
        // 1) L0.5 中清：优先派发（比缩略图清晰），独立额度不挤占瓦片/缩略图
        let has_cover = |v: &Self, page: usize| {
            v.slots[page].cover.is_some() || v.pending_cover.contains_key(&page)
        };
        if self.pending_mid.len() < MAX_MID_INFLIGHT {
            let mut budget = MAX_MID_INFLIGHT - self.pending_mid.len();
            for page in start..=end {
                if budget == 0 {
                    break;
                }
                if has_cover(self, page) {
                    continue; // 满密度封面（或在途）在位 → 无需占位代价
                }
                if self.mid_cached(page).is_some() {
                    continue; // 主线程缓存命中：直接复用（含 LRU 触摸），不发 WorkerMsg::Mid
                }
                if self.slots[page].mid_loading {
                    continue;
                }
                self.slots[page].mid_loading = true;
                let rx = worker.request_mid(
                    self.doc_id,
                    page,
                    scale_factor,
                    self.nav_gen,
                    self.zoom_epoch,
                ); // L2.2+Z2 stamp
                self.obs.raster_reqs += 1; // 切档不重栅回归计数
                self.pending_mid.insert(page, (self.nav_gen, rx));
                budget -= 1;
            }
        }
        // 2) L0 缩略图：仅为「无中清/无在途中清」且「无封面」的可见页派发
        if self.pending_thumb.len() < MAX_THUMB_INFLIGHT {
            let mut tb = MAX_THUMB_INFLIGHT - self.pending_thumb.len();
            for page in start..=end {
                if tb == 0 {
                    break;
                }
                if has_cover(self, page) {
                    continue;
                }
                if self.slots[page].thumb.is_some()
                    || self.slots[page].thumb_loading
                    || self.slots[page].mid.is_some()
                    || self.slots[page].mid_loading
                {
                    continue;
                }
                self.slots[page].thumb_loading = true;
                let rx = worker.request_thumb(self.doc_id, page, self.nav_gen, self.zoom_epoch); // L2.2 enqueue-n_gen
                self.obs.raster_reqs += 1; // 切档不重栅回归计数
                self.pending_thumb.insert(page, (self.nav_gen, rx));
                tb -= 1;
            }
        }
    }
}
