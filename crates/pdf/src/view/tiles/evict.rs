//! PDF 阅读器子模块：瓦片/封面/走廊封面/高倍 cover 逐出与缩放前置迁移。
//! 纯搬移自 `view/tiles.rs`（K205 拆分），逻辑逐字不变；可见性 `pub(super)`→`pub(crate)`
//! （原 `view` 子树可见，拆分后跨子模块/兄弟模块调用需升格）。

#![allow(clippy::too_many_arguments)]

use super::super::*;

impl PdfViewer {
    /// 瓦片字节预算淘汰。**R1/R2/R3 改造**（高倍「方形格子、清晰度不一」根治）：
    /// - **① 正确性清扫先行（不变）**：对**所有页**统一清「同密度整页封面在位 → 瓦片冗余」
    ///   与「`tile_scale` 与当前密度不符 → 过期」两类的瓦片（封面即全页锐化底图、过期片
    ///   回看也必重渲）——这是清扫，**先于且不跳过**钉住判断（钉住格同样被清）。
    /// - **② 预算 LRU 逐出（R1）**：逐出候选**跳过当前钉住格**（`tile_budget_state.pinned`
    ///   = 各可见页 `visible_tile_range_axis(可见 bbox + 纵轴 TILE_MARGIN / 横轴 TILE_MARGIN_COL)` 覆盖的格子，由
    ///   `update_tile_budget_and_degrade` 每帧同源计算）——可见区绝不逐出、下帧不再重请 →
    ///   消灭「逐出→重派→每帧震荡永不收敛」；预算用**动态值**（`tile_budget_state.budget`
    ///   = max(固定, 可见格数×单格字节×1.25)，夹 [`config::pdf::TILE_CACHE_BYTES_MAX`]
    ///   硬顶），钉住集 ≤ 预算**天然成立**。
    /// - **③ 淘汰排名（R2）改视口相对**：`|page − 可见中心页|×1e6 + |row − 该页可见行中心|`
    ///   （与 `plan_tiles_in_window` 派发优先级同源语义），消除「留已滚过的顶行、逐出刚入视
    ///   的行」。
    ///
    /// `tile_budget_state == None`（未走 `ensure_window` 的直接调用，如单测）→ 回退旧语义：
    /// 固定 [`config::pdf::TILE_CACHE_BYTES`] 预算、无钉住、绝对行号排名。旧纹理走
    /// `pending_drops` 显式下线 GPU 纹理。
    pub(crate) fn evict_tiles(&mut self, start: usize, end: usize, scale_factor: f32) {
        // 增量账对账（包1 1d）：`Slot::tile_bytes` 全链**增量**维护 `self.tile_bytes`
        // （入槽/替换 collect.rs:88-93/341-348、密度失效 schedule.rs:76-78、降级
        // budget.rs:231-233、冗余/逐出 evict.rs:50-52/90-92、高倍收割 evict.rs:403-407；
        // 重载/recolor/release 整组归零同步）。此处**不再每帧 O(N) 全量重求**；debug 下以
        // 全量求和作对账断言（增量账漂移即净红），release 零开销。测例直接种槽位账
        // （tests.rs `tile_bytes` 同步显式设全局账）保持不变量。
        #[cfg(debug_assertions)]
        debug_assert_eq!(
            self.tile_bytes,
            self.slots.iter().map(|s| s.tile_bytes).sum::<u64>(),
            "tile_bytes 增量账与槽位账簿总和必须一致（撤增量维护=红）"
        );
        {
            let mut drops: Vec<Arc<RenderImage>> = Vec::new();
            for p in 0..self.slots.len() {
                // 空槽早退（性能税，2026-12-02）：无瓦片字节 + 无封面 / 过渡封面 → 本槽无可
                // 清扫（redundant/stale 进入也只 drain 空 tiles、账面零变动）——跳过
                // `page_card_display_w` + `render_scale` 的每帧密度计算（分页
                // `paged_display_rect` 布局读取，大文档全槽每帧空转）。语义与不早退逐值一致。
                if self.slots[p].tile_bytes == 0
                    && self.slots[p].cover.is_none()
                    && self.slots[p].prev_cover.is_none()
                {
                    continue;
                }
                // B 线：当前密度按页卡显示宽（分页=cell 宽），防分页过采样档误判冗余/过期。
                let cur = render_scale(self.page_card_display_w(p), scale_factor, self.dims[p].0);
                let slot = &mut self.slots[p];
                let redundant = slot.cover.is_some() && (slot.cover_scale - cur).abs() <= 1e-4;
                let stale = (slot.tile_scale - cur).abs() > 1e-4;
                if redundant || stale {
                    let bytes = slot.tile_bytes;
                    slot.tile_bytes = 0;
                    self.tile_bytes = self.tile_bytes.saturating_sub(bytes);
                    for (_, ts) in slot.tiles.drain() {
                        drops.push(ts.image);
                    }
                }
            }
            self.pending_drops.extend(drops);
        }
        // R3 预算 + R1 钉住集（None = 直接调用回退固定预算/无钉住/绝对行号排名）。
        let (budget, center, pinned, mid_rows) = match &self.tile_budget_state {
            Some(s) => (s.budget, s.center, Some(&s.pinned), Some(&s.mid_rows)),
            None => (TILE_CACHE_BYTES, (start + end) / 2, None, None),
        };
        if self.tile_bytes <= budget {
            return;
        }
        let mut candidates: Vec<(u64, usize, u32, u32)> = Vec::new();
        for (page, slot) in self.slots.iter().enumerate() {
            for &(row, col) in slot.tiles.keys() {
                // R1：钉住格（可见矩形 + TILE_MARGIN）绝不逐出。
                if pinned.is_some_and(|ps| ps.contains(&(page, row, col))) {
                    continue;
                }
                // R2：视口相对排名（该页可见行中心；无钉住态的页回落绝对行号=旧语义）。
                let mid = mid_rows.and_then(|m| m.get(&page)).copied().unwrap_or(0);
                let d = (page as i64 - center as i64).unsigned_abs() * 1_000_000
                    + (row as i64 - mid as i64).unsigned_abs();
                candidates.push((d, page, row, col));
            }
        }
        candidates.sort_by_key(|c| std::cmp::Reverse(c.0)); // 最远优先
        for (_, page, row, col) in candidates {
            if self.tile_bytes <= budget {
                break;
            }
            if let Some(slot) = self.slots.get_mut(page)
                && let Some(ts) = slot.tiles.remove(&(row, col))
            {
                let bytes = ts.bytes();
                slot.tile_bytes = slot.tile_bytes.saturating_sub(bytes);
                self.tile_bytes = self.tile_bytes.saturating_sub(bytes);
                self.pending_drops.push(ts.image);
            }
        }
    }

    /// 封面内存管理：**只保留当前想要的封面 `[wanted_first..=wanted_last]`**——F2 起该窗为
    /// 「可见页 + 滚动方向前瞻 1 页」（方向未知时退化对称可见页 ±1），窗外封面逐帧回收。
    /// 窗内 ≤ 可见页+1 页，内存有界且**绝不触发换页风暴**：当前窗口的封面永不被淘汰 →
    /// 不会被反复重请求；窗外的旧封面（随滚动累积）下帧即清。
    ///
    /// `retire` = 方向翻位时**刚退位**的反向相邻页（评审 D1 兜底）：其封面不直接下线，
    /// 转存为有界 `prev_cover`（同一时刻至多 1 张）作该页过渡底图——反向微调滚动重读
    /// 该页、且新封面在途时，底图链 cover→prev_cover→mid→thumb 仍非空，不落「加载中」；
    /// 该页重新入窗（新封面到位由 `collect_cover_results` 顺带回收桥）、或让位给新的
    /// 退位页时即释放。更远窗外页（≥2 页）回翻重渲期间仍可能瞬时落「加载中」（既有行为）。
    /// **L3.3 方向感知（与走廊同款精神）**：本函数的「回退侧驻留」由两处现存机制承担——
    /// ① 封面窗的 `cover_first`（正滚时 = 可见首页，含刚滚过的回退侧邻居页）；② `retire` 桥
    /// （方向翻位瞬间的反向邻居）。窗口封面驻留数不随方向权重扩张（`covers ≤ 可见+1` 内存
    /// 断言不受影响），更远的退位页回翻底图由 L3.2/L3.3 的走廊（0.5 密度、独立 40MB 预算）
    /// 供给——滚动方向一侧的近期过页廊封面已按 `dist−dir_bonus` 保驻留。
    pub(crate) fn evict_covers(
        &mut self,
        wanted_first: usize,
        wanted_last: usize,
        retire: Option<usize>,
    ) {
        let mut drops: Vec<Arc<RenderImage>> = Vec::new();
        let mut out_window: Vec<usize> = Vec::new(); // W2：窗外页（黑名单随窗回收）
        for (page, slot) in self.slots.iter_mut().enumerate() {
            if page >= wanted_first && page <= wanted_last {
                continue;
            }
            out_window.push(page);
            if Some(page) == retire {
                // 刚退位的反向邻居：封面转存为有界过渡底图（prev_cover），不立即下线。
                if slot.cover.is_some()
                    && let Some(old) = slot.cover.take()
                    && let Some(prev) = slot.prev_cover.replace(old)
                {
                    drops.push(prev); // 旧过渡图（如缩放陈旧封面）逐出，保持有界 1 张
                }
            } else {
                if slot.cover.is_some()
                    && let Some(old) = slot.cover.take()
                {
                    drops.push(old);
                }
                // 旧的过渡兜底同样只保留在当前封面窗口/退位页内（窗外随滚即回收，防越滚越积）。
                if slot.prev_cover.is_some()
                    && let Some(old) = slot.prev_cover.take()
                {
                    drops.push(old);
                }
            }
            // D2 高倍过渡活基：窗外页随封面窗**一次性回收**（zoom_base 仅在 armed 高倍过渡期
            // 驻留、settle 组齐由 `clear_zoom_bases_when_group_complete` 即弃；滚出封面窗说明
            // 手势窗口已离开该页 → 连同旧密度马赛克一并释放，防长期持旧档底图/泄漏）。
            if !slot.zoom_base.is_empty() {
                slot.zoom_base.drain(..).for_each(|ts| drops.push(ts.image));
                slot.zoom_base_scale = 0.0;
            }
        }
        // W2：封面窗外的页清失败计数与黑名单（滚出可视区 → 该页回滚时重新尝试封面）。
        for page in out_window {
            self.cover_failures.remove(&page);
            self.cover_blacklist.remove(&page);
        }
        self.pending_drops.extend(drops);
    }

    /// F4/B：走廊封面回收（距视口中心距离 LRU + 字节预算 [`PREFETCH_COVER_BUDGET_BYTES`]）。
    /// 任一非 idle 帧（窗口移动）与 idle 期派发前都调用：只作用于 `slot.prefetch_cover`
    /// （独立于窗口 `slot.cover`，不参与封面驻留计数）。
    /// ① 走廊窗 [vis±M(v)]（L3.2 随速度扩大，idle 回落基线 2）外的全部收回（最远优先）；
    /// ② 窗内超字节预算再逐最远页。**L3.3 方向感知逐出**：排序键 `dist − dir_bonus`，bonus 只给
    /// 「当前滚动方向回退侧」的近期过页——保退位页廊封面驻留（滚回瞬间有底图，不落「加载中」）；
    /// 只影响同距离内的竞争顺序，不改变任何预算/驻留计数。
    /// 逐出的纹理走 `pending_drops` 显式 `drop_image` 下线（防显存/提交内存缓慢累积）。
    pub(crate) fn evict_prefetch_covers(&mut self, vis_center: usize) {
        let n = self.dims.len();
        if n == 0 {
            return;
        }
        // L3.2：窗口随速度扩大（`corridor_margin`），滑窗 [vis±M(v)]（idle v≈0 → M=2 基线）。
        let margin = self.corridor_margin();
        let lo = vis_center.saturating_sub(margin);
        let hi = (vis_center + margin).min(n - 1);
        let dist = |p: usize| (p as i64 - vis_center as i64).unsigned_abs();
        // L3.3：回退侧加成——仅给「当前滚动方向回退侧、且在走廊窗内」的页（正滚向下时回退侧
        // 在视口上方 p<vis_center；反滚时在下方 p>vis_center；方向未知/静止（dir=0）不加成）。
        let dir = self.scroll_dir;
        let bonus = |p: usize| {
            if (dir == 1 && p < vis_center) || (dir == -1 && p > vis_center) {
                config::pdf::PREFETCH_RETURN_SIDE_BONUS as u64
            } else {
                0u64
            }
        };
        let est = |dim: (f32, f32), s: f32| -> u64 {
            let (w, h) = page_bitmap_size(dim, s);
            (w as u64) * (h as u64) * 4
        };
        let mut drops: Vec<Arc<RenderImage>> = Vec::new();
        let mut in_window: Vec<usize> = Vec::new();
        for (p, slot) in self.slots.iter_mut().enumerate() {
            if slot.prefetch_cover.is_none() {
                continue;
            }
            if p < lo || p > hi {
                // ① 走廊窗外 → 收回
                if let Some(img) = slot.prefetch_cover.take() {
                    drops.push(img);
                }
            } else {
                in_window.push(p);
            }
        }
        // ② 窗内超字节预算 → 逐最远页
        let total: u64 = in_window
            .iter()
            .map(|&p| est(self.dims[p], self.slots[p].prefetch_cover_scale))
            .sum();
        if total > config::pdf::PREFETCH_COVER_BUDGET_BYTES {
            // L3.3：排序键 = dist − dir_bonus（回退侧同距离页排名靠后 = 后逐、多驻留）。
            in_window.sort_by(|&a, &b| {
                let ka = dist(a).saturating_sub(bonus(a));
                let kb = dist(b).saturating_sub(bonus(b));
                kb.cmp(&ka) // 键越大（距中心越远/无回退加成）优先逐
            });
            let mut cur = total;
            for p in in_window {
                if cur <= config::pdf::PREFETCH_COVER_BUDGET_BYTES {
                    break;
                }
                if let Some(slot) = self.slots.get_mut(p) {
                    let b = est(self.dims[p], slot.prefetch_cover_scale);
                    if let Some(img) = slot.prefetch_cover.take() {
                        drops.push(img);
                        cur = cur.saturating_sub(b);
                    }
                }
            }
        }
        self.pending_drops.extend(drops);
    }

    /// S5 **高倍 cover 回收**：高倍稳态（`render_scale` 超出 [`config::pdf::COVER_SCALE_CAP`]，
    /// `cover_scale` 被 cap 截断在 4.0）下、可见页瓦片已按 `render_scale` 1:1 全到位
    /// （`tile_scale` 匹配当前密度且非空）——cover 只是 4.0 密度的旧密度整页图，在
    /// 显示 4.x~9.66 倍率下必然拉伸发糊，还叠加 32MB/页 的双驻留与边隙透雾 → 回收该页
    /// `cover`（显式 `drop_image` 下线）。瓦片画在 cover 之上且覆盖可见区，回收后显示不变。
    ///
    /// 动态 guard：`zoom_armed` 期间不回收（防手势中翻面回放时还需要 cover）；回收后若
    /// zoom 反向又需要 cover，由正常 `schedule_covers` 按新密度重派。cap 不升（4.0 恰顶穿
    /// A4 32MB 预算）。配合既有 `evict_tiles` 的「同密度封面冗余清瓦片」，正反向都不再
    /// 双驻留，`double_hold == 0` 内存回归恒成立。
    ///
    /// **评审 BLOCK③ 收窄**：判定从「`!tiles.is_empty()`（≥1 片在槽）」收紧为「该页**可见
    /// 矩形**内全部瓦片都在槽且 `tile_scale≈render_scale`」——否则高倍滚动/收口期首片到达
    /// 就回收 cover，会让未铺满可见区的页瞬间失去底图（闪底）。可见矩形用与瓦片调度同源的
    /// `page_visible_rect`+`visible_tile_range`（含 `TILE_MARGIN` 缓冲）对账，未铺满不回收。
    pub(crate) fn retire_high_scale_covers(
        &mut self,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        window: &Window,
    ) {
        if self.zoom_armed {
            return;
        }
        let n = self.dims.len();
        if n == 0 || start > end {
            return;
        }
        let end = end.min(n - 1);
        let wrap_w = self.wrap_width(window, page_width);
        let mut drops: Vec<Arc<RenderImage>> = Vec::new();
        for page in start..=end {
            let dim = self.dims[page];
            // B 线：S5 回收判定（cover 截断差 / 瓦片密度 / 可见矩形对账）走页卡显示尺寸
            // 单一几何链 `page_tile_window`（与 budget/schedule/evict 组齐同源：disp_h =
            // `page_card_display_size(page).1`）。
            let card_w = self.page_card_display_w(page);
            let cur = render_scale(card_w, scale_factor, dim.0);
            let cscale = cover_scale(dim, card_w, scale_factor);
            if self.slots[page].cover.is_none() {
                continue;
            }
            // 阶段一（只读对账）：cover 密度被 cap 截断（cscale < cur）**且截断差明显**、
            // tile_scale 匹配当前密度、且**可见矩形内全部瓦片在槽**——三者齐备才可回收。
            if cscale < cur - 1e-4
                && cur > cscale * config::pdf::COVER_RETIRE_MIN_RATIO
                && (self.slots[page].tile_scale - cur).abs() <= 1e-4
            {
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
                let s = &self.slots[page];
                // 与 render 侧「原子换」判定共用同一几何（`tile_range_all_in_slot`）：
                // 可见矩形 + margin 每格都在槽 → 瓦片已整组覆盖可见区，cover 可安全回收。
                if !crate::pdf::layout::tile_range_all_in_slot(&s.tiles, r0, c0, r1, c1) {
                    continue;
                }
                // 阶段二（可回收才取 &mut）：离线 cover，置 cover_scale=0（render 侧判等失败、
                // 兼作「S5 已回收」标记，schedule_covers 跳过重派封面防回收-重派死环）。
                let slot = &mut self.slots[page];
                if let Some(old) = slot.cover.take() {
                    drops.push(old);
                    slot.cover_scale = 0.0;
                }
            }
        }
        self.pending_drops.extend(drops);
    }

    /// S2/S4 前置（评审 BLOCK②）：把可见窗内 `cover_scale ≠ 当前 cscale` 的 **stale cover**
    /// （缩放中途正持的旧档整页）迁入有界 `prev_cover` 槽（覆盖旧桥、旧桥下线），`cover=None`
    /// ——让 S2 preview（`collect_prefetch_cover_results` 不再是「cover 在位即弃」……
    /// 此迁移使其从 stale 转 cover=None 后 preview 必然入槽）与 S4 最新档桥对「持旧封面页」
    /// 同时激活；最终档封面由常态 `schedule_covers` 按新 cscale 重派。仅 `zoom_armed` 路径
    /// 调用（jump/滚动语义不受影响——它们走各自既有封面搬迁）。
    /// 返回被顶替下线的旧桥（调用方入 `pending_drops`）。
    pub(crate) fn relocate_stale_zoomed_covers(
        &mut self,
        start: usize,
        end: usize,
        _page_width: f32,
        scale_factor: f32,
    ) -> Vec<Arc<RenderImage>> {
        let n = self.dims.len();
        let mut dropped = Vec::new();
        if n == 0 || start > end {
            return dropped;
        }
        let end = end.min(n - 1);
        for page in start..=end {
            let cscale = cover_scale(
                self.dims[page],
                self.page_card_display_w(page),
                scale_factor,
            );
            let slot = &mut self.slots[page];
            let stale = slot.cover.is_some() && (slot.cover_scale - cscale).abs() > 1e-4;
            if stale && let Some(old) = slot.cover.take() {
                if let Some(prev) = slot.prev_cover.replace(old) {
                    dropped.push(prev);
                }
                // cover_scale 保留下次 stale 判定所需的旧值？——置 0 表示无封面（render 侧
                // 不再按旧档判等显示；preview 已随时可见）。
                slot.cover_scale = 0.0;
            }
        }
        dropped
    }

    /// **D2 高倍缩放过渡活基收割**（Folio 对齐核心，2026-11-30）：`zoom_armed` 首帧对
    /// **高倍可见页**（当前 `render_scale` 严格超出 [`config::pdf::COVER_SCALE_CAP`]——封盖只
    /// 在 cap 处截断、瓦片真密度严格更高才有收割价值）把 `slot.tiles` **整组挪用**为
    /// `zoom_base`（Arc 移动、零新分配），记 `zoom_base_scale = tile_scale`（被挪瓦片的上一档
    /// 真密度）。调用时序在 `relocate_stale_zoomed_covers` 之后、`evict_tiles` 之前：收割后
    /// `slot.tiles` 为空 → settle 新全密瓦片干净重灌无混密；同帧 `evict_tiles` 不会再误逐这些
    /// 旧瓦片（它们已是屏显底、不该被预算逐出）。**幂等**：armed 每帧调用安全（首帧挪空后
    /// `zoom_base_scale>0` 直接跳过）。
    ///
    /// **字节双计防护（设计提醒）**：被挪瓦片从 `slot.tile_bytes`/`self.tile_bytes` **迁出**
    /// （扣账）——zoom_base 是瞬态过渡驻留、settle 组齐即弃，再计入预算压力只会让预算误判
    /// 「超额」逐出远页其它正当瓦片（假预算压力）；扣账后它们不再参与逐出竞争（内存由
    /// `zoom_base` 槽独立持有，settle 清基时自然释放）。低倍（render_scale ≤ COVER_SCALE_CAP）/
    /// 首屏不收割 → zoom_base 恒空、零开销（armed 不触发时该页行为与 D2 前逐字节一致）。
    pub(crate) fn harvest_zoom_base(
        &mut self,
        start: usize,
        end: usize,
        scale_factor: f32,
        _page_width: f32,
    ) {
        let n = self.dims.len();
        if n == 0 || start > end {
            return;
        }
        let end = end.min(n - 1);
        let mut released_bytes = 0u64;
        for page in start..=end {
            // 高倍闸：当前 render_scale 严格超过 COVER_SCALE_CAP 才收割——cap 截断区以下
            // cover = 瓦片同密度、prev_cover 拉伸即够锐，不必动瓦片（保低倍行为不变）。
            let dim = self.dims[page];
            let scale = render_scale(self.page_card_display_w(page), scale_factor, dim.0);
            if scale <= config::pdf::COVER_SCALE_CAP {
                continue;
            }
            let slot = &mut self.slots[page];
            if slot.zoom_base_scale.abs() > 1e-4 {
                continue; // 已在 armed 期收割过（tiles 已挪空）→ 幂等跳过
            }
            if slot.tiles.is_empty() {
                continue;
            }
            slot.zoom_base = slot.tiles.drain().map(|(_, ts)| ts).collect();
            slot.zoom_base_scale = slot.tile_scale;
            released_bytes = released_bytes.saturating_add(slot.tile_bytes);
            slot.tile_bytes = 0;
        }
        if released_bytes > 0 {
            self.tile_bytes = self.tile_bytes.saturating_sub(released_bytes);
        }
    }

    /// **D2 settle 收口清基**：高倍过渡活基（`zoom_base`）的恒久驻留窗口结束——当某页的
    /// **新全密瓦片**（`tile_scale ≈ 当前 render_scale`，settle 后 `schedule_tiles` 重派的新档）
    /// 对可见带**整组就绪**（与 render/continuous.rs `group_complete` 同源同式：
    /// `page_visible_rect` + `visible_tile_range_axis` + `tile_range_all_in_slot`）时，屏显已由
    /// 新全密瓦片原子接管 → 清该页 zoom_base（Arc 入 `pending_drops` 显式下线 + 归零
    /// `zoom_base_scale`），屏显切到新全密、不再显示旧密度马赛克。**armed 期不触发**（无新瓦片、
    /// tile_scale 仍是旧档 → 组齐判定天然失败）；低倍页 zoom_base 恒空直接跳过。默认每日帧
    /// 调用（非静态门控帧，配 `ensure_window` 的 `harvest_zoom_base` 之后调用）。
    pub(crate) fn clear_zoom_bases_when_group_complete(
        &mut self,
        start: usize,
        end: usize,
        scroll_y: f32,
        viewport_h: f32,
        page_width: f32,
        scale_factor: f32,
        window: &Window,
    ) {
        let n = self.dims.len();
        if n == 0 || start > end {
            return;
        }
        let end = end.min(n - 1);
        let wrap_w = self.wrap_width(window, page_width);
        let mut drops: Vec<std::sync::Arc<RenderImage>> = Vec::new();
        for page in start..=end {
            let slot = &self.slots[page];
            if slot.zoom_base.is_empty() {
                continue;
            }
            // B 线／K153：组齐判定与 budget/schedule **同源**——整链走 `page_tile_window`
            // （disp_h = `page_card_display_size(page).1`：分页 = `paged_display_rect.h`、含
            // contain-fit 封顶的 `cell_h`；连续 = display_height）。旧自推
            // `display_height(dim, card_w)` 只按宽轴 snap 量化推导、与分页表达层的 `cell_h`
            // 分道 → 纵轴窗口错位（红测 `evict_zoom_base_group_complete_uses_schedule_disp_h`
            // 锁两路逐值一致，撤修复=红）。
            let Some((_card_w, _disp_h, scale, _bmp, _rect, (r0, c0, r1, c1))) =
                self.page_tile_window(page, scroll_y, viewport_h, page_width, wrap_w, scale_factor)
            else {
                continue;
            };
            // 新全密瓦片必须在槽且密度匹配（settle 后 schedule_tiles 重派）——armed 期无新
            // 瓦片、tile_scale 仍是旧档 → 不清（屏显仍由 zoom_base 供底）。
            if (slot.tile_scale - scale).abs() > 1e-4 || slot.tiles.is_empty() {
                continue;
            }
            if !crate::pdf::layout::tile_range_all_in_slot(&slot.tiles, r0, c0, r1, c1) {
                continue;
            }
            let slot = &mut self.slots[page];
            for ts in slot.zoom_base.drain(..) {
                drops.push(ts.image);
            }
            slot.zoom_base_scale = 0.0;
        }
        self.pending_drops.extend(drops);
    }

    /// Z2 armed 收口前置：立即释放「缩放中间档」的在途预算——`pending_cover`/`pending_tiles`/
    /// `pending_prefetch_cover` 里 `pscale ≠ 当前 cscale` 的条目**直接移除**（rx drop：worker 侧
    /// 的 zoom-epoch 镜像会把它 drop 不渲，静默；预算即释、解开 [`COVER_INFLIGHT`]/瓦片在途被
    /// 中间档占死——P3「队列堆叠」在调度侧的直接释放）。`collect_*` 既有 scale 守卫会弃任何
    /// 漏网脏结果，无需改。中清/缩略无密度区分，不参与（低清底图缩放无关）。幂等，armed 每帧
    /// 调用安全。
    pub(crate) fn drop_stale_scale_pending(&mut self, _page_width: f32, scale_factor: f32) {
        // 在途封面：键=页，条目 (scale, recolor_epoch, nav_gen, rx)。**P1 ③**：密度判据与
        // `collect_cover_results`/`schedule_covers` 同源——满密度 **或** 邻居降档密度都视为有效
        // （否则邻居页 2.0 在途封面会在每个 armed 帧被误清 → 下次 settle 重派 → 逐档抢派计数
        // 虚增，`zoom_gesture_dispatches_only_preview` 回归命中）。
        // **B 线**：密度按页卡显示宽单一真源（分页=cell 宽）；为避开「retain 闭包内调
        // `self` 方法」的借用冲突，先在 retain 之外把在途集合相关页的卡宽一次算好（在途
        // 集合小，≈封面 3 + 瓦片 6 + preview 2 量级）。
        let dims = &self.dims;
        let card_w: std::collections::HashMap<usize, f32> = self
            .pending_cover
            .keys()
            .copied()
            .chain(self.pending_tiles.keys().map(|&(p, _, _)| p))
            .chain(self.pending_prefetch_cover.keys().copied())
            .filter(|&p| p < dims.len())
            .map(|p| (p, self.page_card_display_w(p)))
            .collect();
        let cov_ok = |p: usize, s: f32| -> bool {
            let cw = card_w.get(&p).copied().unwrap_or(dims[p].0);
            let cscale = cover_scale(dims[p], cw, scale_factor);
            (s - cscale).abs() <= 1e-4
                || (s - cscale.min(config::pdf::COVER_SCALE_CAP_NEIGHBOR)).abs() <= 1e-4
        };
        let tile_ok = |p: usize, s: f32| -> bool {
            let cw = card_w.get(&p).copied().unwrap_or(dims[p].0);
            (s - render_scale(cw, scale_factor, dims[p].0)).abs() <= 1e-4
        };
        let prev_ok = |p: usize, ps: f32| -> bool {
            let cw = card_w.get(&p).copied().unwrap_or(dims[p].0);
            let cscale = cover_scale(dims[p], cw, scale_factor);
            let want =
                (cscale * config::pdf::PREFETCH_COVER_DENSITY).min(config::pdf::COVER_SCALE_CAP);
            (ps - want).abs() <= 1e-3
        };
        self.pending_cover.retain(|page, v| {
            let s = v.0;
            *page < dims.len() && cov_ok(*page, s)
        });
        // 在途瓦片：键=(页,row,col)，条目 (scale, nav_gen, rx)。
        self.pending_tiles.retain(|key, v| {
            let s = v.0;
            key.0 < dims.len() && tile_ok(key.0, s)
        });
        // 在途 preview（走廊）：键=页，条目 (pscale, nav_gen, rx)。
        self.pending_prefetch_cover.retain(|page, v| {
            let ps = v.0;
            *page < dims.len() && prev_ok(*page, ps)
        });
    }
}
